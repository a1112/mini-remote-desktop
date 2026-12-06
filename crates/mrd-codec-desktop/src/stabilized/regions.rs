//! Prediction from multiple local translations of the last displayed NV12 picture.
//! The sender discovers translations from pixels. The receiver uses the transmitted field.
use super::{patch, CodecError, Mode, Nv12Size, ViewportUnit};
use std::collections::BTreeMap;

pub(super) const MAGIC: &[u8; 4] = b"MVR1";
const HEADER: usize = 29;
const CELL_W: usize = 32;
const CELL_H: usize = 16;
const MAX_MOTIONS: usize = 8;
const RADIUS: i32 = 24;
const UNKNOWN: u8 = 255;
#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd)]
struct Motion {
    x: i8,
    y: i8,
}

#[derive(Default)]
struct Field {
    motions: Vec<Motion>,
    cells: Vec<u8>,
}

// Two high-contrast luma runs on separate rows distinguish genuine motion from flat fills.
fn candidates(size: Nv12Size, prev: &[u8], now: &[u8], hints: &[Motion]) -> Vec<Motion> {
    let (w, h) = (size.width, size.height);
    let margin = RADIUS as usize + 8;
    if w <= 2 * margin || h <= 2 * margin {
        return Vec::new();
    }
    let mut votes = BTreeMap::<Motion, usize>::new();
    let mut known = hints.to_vec();
    let zero = Motion::default();
    if !known.contains(&zero) {
        known.push(zero);
    }
    for gy in 0..6 {
        for gx in 0..8 {
            let x = margin + (2 * gx + 1) * (w - 2 * margin) / 16;
            let y = margin + (2 * gy + 1) * (h - 2 * margin) / 12;
            let n = y * w + x;
            let a = &now[n..n + 8];
            let b = &now[n + 2 * w..n + 2 * w + 8];
            let min = a.iter().chain(b).min().unwrap();
            let max = a.iter().chain(b).max().unwrap();
            if max - min < 12 {
                continue;
            }
            let matches = |m: Motion| {
                let p = n.wrapping_add_signed(isize::from(m.y) * w as isize + isize::from(m.x));
                prev[p..p + 8] == *a && prev[p + 2 * w..p + 2 * w + 8] == *b
            };
            let mut found = known.iter().copied().find(|&m| matches(m));
            if found.is_none() {
                // Ambiguous repetitive patches cannot introduce a new vector.
                'search: for dy in -RADIUS..=RADIUS {
                    for dx in -RADIUS..=RADIUS {
                        let motion = Motion {
                            x: dx as i8,
                            y: dy as i8,
                        };
                        if matches(motion) {
                            if found.is_some() {
                                found = None;
                                break 'search;
                            }
                            found = Some(motion);
                        }
                    }
                }
                if let Some(m) = found {
                    if known.len() < MAX_MOTIONS + 1 {
                        known.push(m);
                    }
                }
            }
            if let Some(m) = found {
                *votes.entry(m).or_default() += 1;
            }
        }
    }
    let mut supported: Vec<_> = votes.into_iter().filter(|(_, n)| *n >= 2).collect();
    supported.sort_by_key(|(m, n)| (std::cmp::Reverse(*n), *m));
    if !(2..=MAX_MOTIONS).contains(&supported.len()) {
        return Vec::new();
    }
    supported.into_iter().map(|(m, _)| m).collect()
}

impl Field {
    fn estimate(&mut self, size: Nv12Size, prev: &[u8], now: &[u8]) -> bool {
        let motions = candidates(size, prev, now, &self.motions);
        if motions.is_empty() {
            return false;
        }
        let (w, h) = (size.width, size.height);
        let (cols, rows) = (w.div_ceil(CELL_W), h.div_ceil(CELL_H));
        self.cells.clear();
        let mut supported = 0;
        let mut counts = [0usize; MAX_MOTIONS];
        for by in 0..rows {
            let y = by * CELL_H;
            let bh = CELL_H.min(h - y);
            for bx in 0..cols {
                let x = bx * CELL_W;
                let bw = CELL_W.min(w - x);
                let mut votes = [0u8; MAX_MOTIONS];
                for fy in [1, 3] {
                    for fx in [1, 3, 5] {
                        let px = x + fx * bw / 6;
                        let py = y + fy * bh / 4;
                        let value = now[py * w + px];
                        for (idx, m) in motions.iter().enumerate() {
                            let sx = px as i32 + i32::from(m.x);
                            let sy = py as i32 + i32::from(m.y);
                            if sx >= 0
                                && sy >= 0
                                && sx < w as i32
                                && sy < h as i32
                                && prev[sy as usize * w + sx as usize] == value
                            {
                                votes[idx] += 1;
                            }
                        }
                    }
                }
                let mut best = 0;
                for i in 1..motions.len() {
                    if votes[i] > votes[best] {
                        best = i;
                    }
                }
                if votes[best] >= 2 {
                    self.cells.push(best as u8);
                    supported += 1;
                    counts[best] += 1;
                } else {
                    self.cells.push(UNKNOWN);
                }
            }
        }
        if supported * 5 < cols * rows * 3
            || counts.iter().filter(|n| **n * 64 >= cols * rows).count() < 2
        {
            return false;
        }
        // Occluded and newly exposed samples inherit the nearest known horizontal
        // neighbour. Entire unclassified bands inherit the adjacent known row.
        let mut valid_rows = Vec::with_capacity(rows);
        for (by, row) in self.cells.chunks_exact_mut(cols).enumerate() {
            if let Some(first) = row.iter().position(|n| *n != UNKNOWN) {
                let mut nearest = row[first];
                for cell in row {
                    if *cell == UNKNOWN {
                        *cell = nearest;
                    } else {
                        nearest = *cell;
                    }
                }
                valid_rows.push(by);
            }
        }
        for by in 0..rows {
            if self.cells[by * cols] == UNKNOWN {
                let from = *valid_rows.iter().min_by_key(|n| n.abs_diff(by)).unwrap() * cols;
                self.cells.copy_within(from..from + cols, by * cols);
            }
        }
        self.motions = motions;
        true
    }

    fn pack(&self, size: Nv12Size, out: &mut Vec<u8>) {
        out.clear();
        out.push(self.motions.len() as u8);
        for m in &self.motions {
            out.extend_from_slice(&[m.x as u8, m.y as u8]);
        }
        let cols = size.width.div_ceil(CELL_W);
        let rows = size.height.div_ceil(CELL_H);
        let mut by = 0;
        while by < rows {
            let row = &self.cells[by * cols..(by + 1) * cols];
            let mut next = by + 1;
            while next < rows && self.cells[next * cols..(next + 1) * cols] == *row {
                next += 1;
            }
            out.extend_from_slice(&((next - by) as u16).to_le_bytes());
            let mut x = 0;
            while x < cols {
                let id = row[x];
                let len = row[x..].iter().position(|v| *v != id).unwrap_or(cols - x);
                out.extend_from_slice(&[len as u8, id]);
                x += len;
            }
            by = next;
        }
    }

    fn unpack(&mut self, size: Nv12Size, bytes: &[u8]) -> Result<(), CodecError> {
        let invalid = || CodecError::Invalid("regional motion field");
        let (&count, mut input) = bytes.split_first().ok_or_else(invalid)?;
        if !(2..=MAX_MOTIONS).contains(&(count as usize)) {
            return Err(invalid());
        }
        self.motions.clear();
        self.cells.clear();
        for _ in 0..count {
            let (&[x, y], rest) = input.split_first_chunk::<2>().ok_or_else(invalid)?;
            input = rest;
            let m = Motion {
                x: x as i8,
                y: y as i8,
            };
            if i32::from(m.x).abs() > RADIUS
                || i32::from(m.y).abs() > RADIUS
                || self.motions.contains(&m)
            {
                return Err(invalid());
            }
            self.motions.push(m);
        }
        let cols = size.width.div_ceil(CELL_W);
        let rows = size.height.div_ceil(CELL_H);
        let mut by = 0;
        while by < rows {
            let (&n, rest) = input.split_first_chunk::<2>().ok_or_else(invalid)?;
            input = rest;
            let repeat = usize::from(u16::from_le_bytes(n));
            if repeat == 0 || by + repeat > rows {
                return Err(invalid());
            }
            let start = self.cells.len();
            let mut written = 0;
            let mut previous = None;
            while written < cols {
                let (&[len, id], rest) = input.split_first_chunk::<2>().ok_or_else(invalid)?;
                input = rest;
                let len = usize::from(len);
                if len == 0 || written + len > cols || id >= count || previous == Some(id) {
                    return Err(invalid());
                }
                self.cells.resize(self.cells.len() + len, id);
                previous = Some(id);
                written += len;
            }
            for _ in 1..repeat {
                self.cells.extend_from_within(start..start + cols);
            }
            by += repeat;
        }
        if !input.is_empty() {
            return Err(invalid());
        }
        Ok(())
    }

    fn predict(&self, size: Nv12Size, reference: &[u8], out: &mut [u8]) {
        let cols = size.width.div_ceil(CELL_W);
        for (by, row) in self.cells.chunks_exact(cols).enumerate() {
            let mut bx = 0;
            while bx < cols {
                let id = row[bx];
                let next = bx + row[bx..].iter().position(|v| *v != id).unwrap_or(cols - bx);
                let m = self.motions[usize::from(id)];
                for (c, start) in [(1, 0), (2, size.width * size.height)] {
                    let w = size.width / c;
                    let h = size.height / c;
                    let x = bx * CELL_W / c;
                    let count = (next * CELL_W / c).min(w) - x;
                    let sx = (x as i32 + i32::from(m.x).div_euclid(c as i32)).rem_euclid(w as i32)
                        as usize;
                    let first = count.min(w - sx) * c;
                    let dy = i32::from(m.y).div_euclid(c as i32);
                    for y in by * CELL_H / c..((by + 1) * CELL_H / c).min(h) {
                        let sy = (y as i32 + dy).rem_euclid(h as i32) as usize;
                        let src =
                            &reference[start + sy * size.width..start + (sy + 1) * size.width];
                        let dest = &mut out[start + y * size.width + x * c
                            ..start + y * size.width + (x + count) * c];
                        dest[..first].copy_from_slice(&src[sx * c..sx * c + first]);
                        dest[first..].copy_from_slice(&src[..count * c - first]);
                    }
                }
                bx = next;
            }
        }
    }
}

#[derive(Default)]
pub struct RegionalStats {
    pub detected_inputs: usize,
    pub frames: usize,
    pub largest_field_bytes: usize,
    pub max_vectors: usize,
    pub budget_fallbacks: usize,
    pub tile_counts: [usize; 3],
    pub repair_keys: usize,
    pub compressed_fields: usize,
}
pub(super) struct Encoder {
    field: Field,
    packed: Vec<u8>,
    prediction: Vec<u8>,
    pub stats: RegionalStats,
    compressor: zstd::bulk::Compressor<'static>,
}
impl Encoder {
    pub fn new(size: Nv12Size) -> Result<Self, CodecError> {
        Ok(Self {
            compressor: zstd::bulk::Compressor::new(1)?,
            field: Field::default(),
            packed: Vec::new(),
            prediction: vec![0; size.frame_len()],
            stats: RegionalStats::default(),
        })
    }
    pub fn detect(&mut self, size: Nv12Size, prev: &[u8], now: &[u8]) -> bool {
        let ok = self.field.estimate(size, prev, now);
        self.stats.detected_inputs += usize::from(ok);
        ok
    }
    pub fn encode(
        &mut self,
        size: Nv12Size,
        prev: &[u8],
        frame: &mrd_pipeline_core::CapturedFrame,
        base: u64,
        writer: &mut patch::Writer,
    ) -> Result<Option<ViewportUnit>, CodecError> {
        self.field.predict(size, prev, &mut self.prediction);
        self.field.pack(size, &mut self.packed);
        let mut compact = false;
        if self.packed.len() > 64 {
            let data = self.compressor.compress(&self.packed)?;
            if data.len() + 1 < self.packed.len() {
                self.packed.clear();
                self.packed.push(0);
                self.packed.extend(data);
                compact = true;
            }
        }
        let overhead = HEADER + self.packed.len();
        let mut selected = None;
        for (code, layout) in [
            patch::Layout::Columns32,
            patch::Layout::Columns64,
            patch::Layout::Columns128,
        ]
        .into_iter()
        .enumerate()
        {
            if let Some((step, data)) = writer.encode_with_overhead(
                size,
                &self.prediction,
                &frame.data,
                overhead,
                layout,
            )? {
                selected = Some((code, step, data));
                break;
            }
        }
        let Some((code, step, data)) = selected else {
            self.stats.budget_fallbacks += 1;
            return Ok(None);
        };
        let mut bytes = Vec::with_capacity(overhead + data.len());
        bytes.extend_from_slice(MAGIC);
        bytes.extend_from_slice(&(size.width as u16).to_le_bytes());
        bytes.extend_from_slice(&(size.height as u16).to_le_bytes());
        bytes.extend_from_slice(&base.to_le_bytes());
        bytes.extend_from_slice(&frame.timestamp_us.to_le_bytes());
        bytes.push((code as u8) << 6 | step);
        bytes.extend_from_slice(&(self.packed.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&self.packed);
        bytes.extend(data);
        self.stats.frames += 1;
        self.stats.compressed_fields += usize::from(compact);
        self.stats.tile_counts[code] += 1;
        self.stats.max_vectors = self.stats.max_vectors.max(self.field.motions.len());
        self.stats.largest_field_bytes = self.stats.largest_field_bytes.max(self.packed.len());
        Ok(Some(ViewportUnit {
            codec_bytes: bytes.len(),
            bytes,
            mode: Mode::MotionPatch,
            is_keyframe: false,
        }))
    }
}

pub(super) struct Decoder {
    field: Field,
    scratch: Vec<u8>,
    pub frames: usize,
    decompressor: zstd::bulk::Decompressor<'static>,
    unpacked: Vec<u8>,
}
impl Decoder {
    pub fn new(size: Nv12Size) -> Result<Self, CodecError> {
        let mut decompressor = zstd::bulk::Decompressor::new()?;
        decompressor.set_parameter(zstd::zstd_safe::DParameter::WindowLogMax(17))?;
        Ok(Self {
            decompressor,
            unpacked: Vec::new(),
            field: Field::default(),
            scratch: vec![0; size.frame_len()],
            frames: 0,
        })
    }
    pub fn decode(
        &mut self,
        size: Nv12Size,
        reference: &mut Vec<u8>,
        last: Option<u64>,
        wire: &[u8],
        reader: &mut patch::Reader,
    ) -> Result<(u64, usize), CodecError> {
        if wire.len() <= HEADER
            || wire.get(..4) != Some(MAGIC)
            || wire.len() > size.max_packet_len()
            || usize::from(u16::from_le_bytes([wire[4], wire[5]])) != size.width
            || usize::from(u16::from_le_bytes([wire[6], wire[7]])) != size.height
        {
            return Err(CodecError::Invalid("regional update header"));
        }
        let base = u64::from_le_bytes(wire[8..16].try_into().unwrap());
        let pts = u64::from_le_bytes(wire[16..24].try_into().unwrap());
        if last != Some(base) || pts <= base {
            return Err(CodecError::NeedKeyframe);
        }
        let step = usize::from(wire[24] & 63);
        let layout = match wire[24] >> 6 {
            0 => patch::Layout::Columns32,
            1 => patch::Layout::Columns64,
            2 => patch::Layout::Columns128,
            _ => return Err(CodecError::Invalid("regional patch layout")),
        };
        let field_bytes = u32::from_le_bytes(wire[25..29].try_into().unwrap()) as usize;
        let (field, patch) = wire[HEADER..]
            .split_at_checked(field_bytes)
            .ok_or(CodecError::Invalid("regional field length"))?;
        let field = if let Some(input) = field.strip_prefix(&[0]) {
            let limit = 1
                + 2 * MAX_MOTIONS
                + size.height.div_ceil(CELL_H) * (2 + 2 * size.width.div_ceil(CELL_W));
            if input.len() > zstd::zstd_safe::compress_bound(limit)
                || zstd::zstd_safe::find_frame_compressed_size(input).ok() != Some(input.len())
            {
                return Err(CodecError::Invalid("regional field payload"));
            }
            self.unpacked.resize(limit, 0);
            let n = self
                .decompressor
                .decompress_to_buffer(input, &mut self.unpacked[..])?;
            &self.unpacked[..n]
        } else {
            field
        };
        self.field.unpack(size, field)?;
        self.field.predict(size, reference, &mut self.scratch);
        reader.apply_layout(size, &mut self.scratch, step, patch, layout)?;
        std::mem::swap(&mut self.scratch, reference);
        self.frames += 1;
        Ok((pts, step))
    }
}
