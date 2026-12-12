//! Lossless NV12 screen updates for experiments over an ordered message stream.
//! Each delta names the preceding sequence implicitly. A key is independently decodable.
use std::io;
use thiserror::Error;
use zstd::bulk::{Compressor, Decompressor};

#[cfg(feature = "hybrid")]
pub mod hybrid;
#[cfg(feature = "hybrid")]
pub mod stabilized;

const MAGIC: &[u8; 4] = b"MDT1";
const HEADER: usize = 25;
const KEY: u8 = 0;
const REPEAT: u8 = 1;
const PATCH: u8 = 2;
const MAX_SHIFT: i16 = 32;
const REFRESH_US: u64 = 4_000_000;

#[derive(Debug, Error)]
pub enum CodecError {
    #[error("unsupported NV12 dimensions")]
    Geometry,
    #[error("invalid desktop frame: {0}")]
    Invalid(&'static str),
    #[error("a new desktop keyframe is required")]
    NeedKeyframe,
    #[error("zstd: {0}")]
    Compression(#[from] io::Error),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Nv12Size {
    width: usize,
    height: usize,
}

impl Nv12Size {
    pub fn new(width: usize, height: usize) -> Result<Self, CodecError> {
        if !(2..=4096).contains(&width)
            || !(2..=4096).contains(&height)
            || !width.is_multiple_of(2)
            || !height.is_multiple_of(2)
            || width * height > 4096 * 2160
        {
            return Err(CodecError::Geometry);
        }
        Ok(Self { width, height })
    }

    fn rows(self) -> usize {
        self.height + self.height / 2
    }
    pub fn frame_len(self) -> usize {
        self.width * self.rows()
    }
    fn max_patch_len(self) -> usize {
        4 + self.rows() * (self.width + 6)
    }
    pub fn max_packet_len(self) -> usize {
        HEADER + zstd::zstd_safe::compress_bound(self.max_patch_len())
    }
}

pub struct EncodedDesktop {
    pub bytes: Vec<u8>,
    pub is_keyframe: bool,
}

pub struct DesktopEncoder {
    size: Nv12Size,
    compressor: Compressor<'static>,
    previous: Vec<u8>,
    patch: Vec<u8>,
    sequence: u64,
    last_pts: Option<u64>,
    last_key_pts: u64,
    predict_scroll: bool,
    compact_keys: Option<CompactKeys>,
}

struct CompactKeys {
    frame_bytes: u64,
    compressor: Compressor<'static>,
    smaller_keys: u64,
}

impl DesktopEncoder {
    pub fn new(size: Nv12Size) -> Result<Self, CodecError> {
        Ok(Self {
            size,
            compressor: Compressor::new(1)?,
            previous: Vec::new(),
            patch: Vec::new(),
            sequence: 0,
            last_pts: None,
            last_key_pts: 0,
            predict_scroll: true,
            compact_keys: None,
        })
    }

    /// Disabling the motion predictor emits wire-compatible literal row spans for A/B testing.
    pub fn set_scroll_prediction(&mut self, enabled: bool) {
        self.predict_scroll = enabled;
    }

    /// Spend extra work on a compressible independent picture only when its first
    /// representation exceeds one frame's share of the available transport rate.
    pub fn set_link_capacity(&mut self, kbps: u32, fps: u32) -> Result<(), CodecError> {
        if kbps == 0 || fps == 0 {
            return Err(CodecError::Invalid("link capacity or frame rate"));
        }
        let frame_bytes = u64::from(kbps) * 1000 / (8 * u64::from(fps));
        if let Some(keys) = self.compact_keys.as_mut() {
            keys.frame_bytes = frame_bytes;
        } else {
            self.compact_keys = Some(CompactKeys {
                frame_bytes,
                compressor: Compressor::new(12)?,
                smaller_keys: 0,
            });
        }
        Ok(())
    }

    pub fn key_compression_stats(&self) -> Option<(u64, u64)> {
        self.compact_keys
            .as_ref()
            .map(|k| (k.frame_bytes, k.smaller_keys))
    }

    pub fn encode(
        &mut self,
        nv12: &[u8],
        pts_us: u64,
        force_key: bool,
    ) -> Result<EncodedDesktop, CodecError> {
        if nv12.len() != self.size.frame_len() {
            return Err(CodecError::Invalid("buffer length"));
        }
        if self.last_pts.is_some_and(|last| pts_us <= last) {
            return Err(CodecError::Invalid("timestamp"));
        }
        let next = self
            .sequence
            .checked_add(1)
            .ok_or(CodecError::Invalid("sequence exhausted"))?;
        let kind =
            if force_key || self.previous.is_empty() || pts_us - self.last_key_pts >= REFRESH_US {
                KEY
            } else if nv12 == self.previous {
                REPEAT
            } else if make_patch(
                self.size,
                &self.previous,
                nv12,
                self.predict_scroll,
                &mut self.patch,
            ) {
                PATCH
            } else {
                KEY
            };
        let mut packet = Vec::with_capacity(HEADER);
        packet.extend_from_slice(MAGIC);
        packet.push(kind);
        packet.extend_from_slice(&(self.size.width as u16).to_le_bytes());
        packet.extend_from_slice(&(self.size.height as u16).to_le_bytes());
        packet.extend_from_slice(&self.sequence.to_le_bytes());
        packet.extend_from_slice(&pts_us.to_le_bytes());
        if kind != REPEAT {
            let source = if kind == PATCH {
                self.patch.as_slice()
            } else {
                nv12
            };
            let mut payload = self.compressor.compress(source)?;
            if let Some(keys) = self.compact_keys.as_mut() {
                // Skip dense video probes. The fast representation remains a valid fallback.
                if kind == KEY
                    && (HEADER + payload.len()) as u64 > keys.frame_bytes
                    && payload.len() <= source.len() / 16
                {
                    let smaller = keys.compressor.compress(source)?;
                    if smaller.len() < payload.len() {
                        payload = smaller;
                        keys.smaller_keys += 1;
                    }
                }
            }
            packet.extend_from_slice(&payload);
            self.previous.clear();
            self.previous.extend_from_slice(nv12);
        }
        if kind == KEY {
            self.last_key_pts = pts_us;
        }
        self.sequence = next;
        self.last_pts = Some(pts_us);
        Ok(EncodedDesktop {
            bytes: packet,
            is_keyframe: kind == KEY,
        })
    }
}

// Compare a few changed scanlines to the previous frame. Every predicted byte is
// subsequently checked; a poor vote costs bandwidth only. Luma and chroma can move independently.
fn scroll_offset(current: &[u8], previous: &[u8], width: usize) -> i16 {
    let rows = current.len() / width;
    let limit = MAX_SHIFT.min((rows - 1) as i16);
    let mut votes = [0u8; 2 * MAX_SHIFT as usize + 1];
    for band in 0..8 {
        let range = band * rows / 8..(band + 1) * rows / 8;
        let mut changed = range.filter(|&y| row(current, width, y) != row(previous, width, y));
        let Some(y) = changed.find(|&y| {
            let line = row(current, width, y);
            line.iter().any(|&value| value != line[0])
        }) else {
            continue;
        };
        for shift in -limit..=limit {
            let src = shifted(y, shift, rows);
            if row(current, width, y) == row(previous, width, src) {
                votes[(shift + MAX_SHIFT) as usize] += 1;
            }
        }
    }
    (-limit..=limit)
        .filter(|&s| votes[(s + MAX_SHIFT) as usize] >= 2)
        .max_by_key(|&s| (votes[(s + MAX_SHIFT) as usize], -s.abs()))
        .unwrap_or(0)
}

fn row(data: &[u8], width: usize, y: usize) -> &[u8] {
    &data[y * width..(y + 1) * width]
}
fn shifted(y: usize, shift: i16, rows: usize) -> usize {
    (y as isize + isize::from(shift)).rem_euclid(rows as isize) as usize
}

fn make_patch(
    size: Nv12Size,
    previous: &[u8],
    current: &[u8],
    predict: bool,
    patch: &mut Vec<u8>,
) -> bool {
    patch.clear();
    patch.resize(4, 0);
    for (index, (start, rows)) in [(0, size.height), (size.height, size.height / 2)]
        .into_iter()
        .enumerate()
    {
        let range = start * size.width..(start + rows) * size.width;
        let old = &previous[range.clone()];
        let new = &current[range];
        if new == old {
            continue;
        }
        let shift = if predict {
            scroll_offset(new, old, size.width)
        } else {
            0
        };
        patch[index * 2..index * 2 + 2].copy_from_slice(&shift.to_le_bytes());
        for (y, line) in new.chunks_exact(size.width).enumerate() {
            let pred = row(old, size.width, shifted(y, shift, rows));
            if line == pred {
                continue;
            }
            let first = line.iter().zip(pred).position(|(a, b)| a != b).unwrap();
            let last = line.iter().zip(pred).rposition(|(a, b)| a != b).unwrap();
            for n in [start + y, first, last - first + 1] {
                patch.extend_from_slice(&(n as u16).to_le_bytes());
            }
            patch.extend_from_slice(&line[first..=last]);
            // A dense patch also pays for indices. Bound work and encode an independent key.
            if patch.len() >= size.frame_len() * 3 / 5 {
                return false;
            }
        }
    }
    true
}

pub struct DecodedDesktop<'a> {
    pub sequence: u64,
    pub timestamp_us: u64,
    pub is_keyframe: bool,
    pub nv12: &'a [u8],
}

pub struct DesktopDecoder {
    size: Nv12Size,
    decompressor: Decompressor<'static>,
    previous: Vec<u8>,
    scratch: Vec<u8>,
    last: Option<(u64, u64)>,
}

impl DesktopDecoder {
    pub fn new(size: Nv12Size) -> Result<Self, CodecError> {
        let mut decompressor = Decompressor::new()?;
        decompressor.set_parameter(zstd::zstd_safe::DParameter::WindowLogMax(24))?;
        Ok(Self {
            size,
            decompressor,
            previous: Vec::new(),
            scratch: Vec::new(),
            last: None,
        })
    }

    pub fn decode(&mut self, packet: &[u8]) -> Result<DecodedDesktop<'_>, CodecError> {
        let size = self.size;
        if packet.len() < HEADER || packet.len() > size.max_packet_len() || &packet[..4] != MAGIC {
            return Err(CodecError::Invalid("header"));
        }
        if read_u16(packet, 5) != size.width || read_u16(packet, 7) != size.height {
            return Err(CodecError::Geometry);
        }
        let kind = packet[4];
        let seq = u64::from_le_bytes(packet[9..17].try_into().unwrap());
        let pts = u64::from_le_bytes(packet[17..25].try_into().unwrap());
        if self.last.is_some_and(|(s, t)| seq <= s || pts <= t) {
            return Err(CodecError::Invalid("stale frame"));
        }
        if kind != KEY && self.last.and_then(|(s, _)| s.checked_add(1)) != Some(seq) {
            return Err(CodecError::NeedKeyframe);
        }
        let payload = &packet[HEADER..];
        match kind {
            REPEAT if payload.is_empty() => {}
            KEY | PATCH => {
                if zstd::zstd_safe::find_frame_compressed_size(payload).ok() != Some(payload.len())
                {
                    return Err(CodecError::Invalid("compressed frame length"));
                }
                let limit = if kind == KEY {
                    size.frame_len()
                } else {
                    size.max_patch_len()
                };
                self.scratch.clear();
                self.scratch.reserve(limit);
                let written = self
                    .decompressor
                    .decompress_to_buffer(payload, &mut self.scratch)?;
                if written > limit {
                    return Err(CodecError::Invalid("decompressed length"));
                }
                if kind == KEY {
                    if written != size.frame_len() {
                        return Err(CodecError::Invalid("key length"));
                    }
                    std::mem::swap(&mut self.previous, &mut self.scratch);
                } else {
                    apply_patch(size, &mut self.previous, &self.scratch)?;
                }
            }
            _ => return Err(CodecError::Invalid("frame type or repeat length")),
        }
        self.last = Some((seq, pts));
        Ok(DecodedDesktop {
            sequence: seq,
            timestamp_us: pts,
            is_keyframe: kind == KEY,
            nv12: &self.previous,
        })
    }
}

fn read_u16(data: &[u8], offset: usize) -> usize {
    u16::from_le_bytes([data[offset], data[offset + 1]]) as usize
}

fn apply_patch(size: Nv12Size, frame: &mut [u8], patch: &[u8]) -> Result<(), CodecError> {
    if patch.len() < 4 {
        return Err(CodecError::Invalid("short prediction"));
    }
    let shifts = [
        i16::from_le_bytes([patch[0], patch[1]]),
        i16::from_le_bytes([patch[2], patch[3]]),
    ];
    let plane_rows = [size.height, size.height / 2];
    for (shift, rows) in shifts.into_iter().zip(plane_rows) {
        if shift.unsigned_abs() > MAX_SHIFT as u16 || shift.unsigned_abs() as usize >= rows {
            return Err(CodecError::Invalid("row shift"));
        }
    }
    // Validate every span before changing the reference. A rejected update is retryable.
    let mut last = None;
    let mut data = &patch[4..];
    while !data.is_empty() {
        if data.len() < 6 {
            return Err(CodecError::Invalid("short span"));
        }
        let (y, x, len) = (read_u16(data, 0), read_u16(data, 2), read_u16(data, 4));
        if y >= size.rows()
            || last.is_some_and(|v| y <= v)
            || x + len > size.width
            || len == 0
            || data.len() - 6 < len
        {
            return Err(CodecError::Invalid("row span"));
        }
        last = Some(y);
        data = &data[6 + len..];
    }
    let (y, uv) = frame.split_at_mut(size.width * size.height);
    for ((plane, shift), rows) in [y, uv].into_iter().zip(shifts).zip(plane_rows) {
        if shift != 0 {
            plane.rotate_left(shifted(0, shift, rows) * size.width);
        }
    }
    data = &patch[4..];
    while !data.is_empty() {
        let dest = read_u16(data, 0) * size.width + read_u16(data, 2);
        let len = read_u16(data, 4);
        frame[dest..dest + len].copy_from_slice(&data[6..6 + len]);
        data = &data[6 + len..];
    }
    Ok(())
}
