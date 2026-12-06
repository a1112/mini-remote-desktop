//! Absolute pixel updates in a stabilized NV12 canvas. The preceding display
//! timestamp is carried by the outer stream, so gaps require a new anchor.
use super::{CodecError, Nv12Size};
use zstd::bulk::{Compressor, Decompressor};

const TILE: usize = 32;
const META: usize = 7;
const STEPS: [usize; 10] = [1, 2, 3, 4, 6, 8, 12, 16, 24, 32];
const KEY_STEPS: [usize; 7] = [4, 6, 8, 10, 12, 16, 24];

fn sample_len(size: Nv12Size, step: usize) -> usize {
    size.width.div_ceil(step) * size.height.div_ceil(step)
        + 2 * (size.width / 2).div_ceil(step) * (size.height / 2).div_ceil(step)
}
#[derive(Clone, Copy, Debug)]
struct Rect {
    plane: usize,
    detail: bool,
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}

impl Rect {
    fn channels(self) -> usize {
        self.plane + 1
    }
    fn bytes(self, step: usize) -> usize {
        let step = self.sample_step(step);
        self.w.div_ceil(step) * self.h.div_ceil(step) * self.channels()
    }
    fn sample_step(self, step: usize) -> usize {
        if self.detail {
            step.min(4)
        } else {
            step
        }
    }
}

// Flat horizontal runs inside a changed rectangle are common in text and UI fills.
// Keep their boundaries readable even when a coarser grid is used for texture.
fn contains_flat_run(plane: &[u8], pitch: usize, r: Rect) -> bool {
    if r.plane != 0 || r.w < 6 {
        return false;
    }
    (0..r.h).step_by(3).any(|dy| {
        let p = (r.y + dy) * pitch + r.x;
        let mut run = 1;
        plane[p..p + r.w].windows(2).any(|pair| {
            run = if pair[0] == pair[1] { run + 1 } else { 1 };
            run >= 6
        })
    })
}

pub(super) struct Writer {
    compressor: Compressor<'static>,
    rects: Vec<Rect>,
    raw: Vec<u8>,
    budget: usize,
    nominal_budget: usize,
}
impl Writer {
    pub fn spatial_key(
        &mut self,
        size: Nv12Size,
        source: &[u8],
        max_bytes: usize,
    ) -> Result<Option<(u8, Vec<u8>)>, CodecError> {
        for step in KEY_STEPS {
            // Avoid repeated full-image filtering when even fourfold compression
            // of the sampled raster would exceed the allowed independent burst.
            if sample_len(size, step) > max_bytes.saturating_mul(4) && step != 24 {
                continue;
            }
            self.raw.clear();
            for (c, start, w, h) in [
                (1, 0, size.width, size.height),
                (2, size.width * size.height, size.width / 2, size.height / 2),
            ] {
                let plane = &source[start..];
                for y in (0..h).step_by(step) {
                    for x in (0..w).step_by(step) {
                        let (cols, rows) = (step.min(w - x), step.min(h - y));
                        let mut sums = [0u32; 2];
                        for yy in 0..rows {
                            let p = (y + yy) * size.width + x * c;
                            for pixel in plane[p..p + cols * c].chunks_exact(c) {
                                for ch in 0..c {
                                    sums[ch] += u32::from(pixel[ch]);
                                }
                            }
                        }
                        let n = (rows * cols) as u32;
                        self.raw.extend(
                            sums[..c]
                                .iter()
                                .map(|v| ((((v + n / 2) / n + 2) / 4) * 4).min(255) as u8),
                        );
                    }
                }
            }
            let bytes = self.compressor.compress(&self.raw)?;
            if bytes.len() + super::HEADER + super::KEY_HEADER <= max_bytes {
                return Ok(Some((step as u8, bytes)));
            }
        }
        Ok(None)
    }
    pub fn new(bps: u32, fps: u32) -> Result<Self, CodecError> {
        if fps == 0 || bps == 0 {
            return Err(CodecError::Invalid("viewport update rate"));
        }
        // Leave room for independent refresh pictures and transport headers.
        let budget = (u64::from(bps) * 7 / (u64::from(fps) * 80)) as usize;
        Ok(Self {
            compressor: Compressor::new(1)?,
            rects: Vec::new(),
            raw: Vec::new(),
            budget,
            nominal_budget: budget,
        })
    }
    pub fn limit_to_link(&mut self, kbps: u32, fps: u32) {
        // Reserve half the frame interval for scheduling, protocol bytes and decode.
        self.budget = self
            .nominal_budget
            .min((u64::from(kbps) * 1000 / (16 * u64::from(fps))) as usize);
    }
    pub fn budget(&self) -> usize {
        self.budget
    }
    pub fn encode(
        &mut self,
        size: Nv12Size,
        old: &[u8],
        new: &[u8],
    ) -> Result<Option<(u8, Vec<u8>)>, CodecError> {
        self.rects.clear();
        let y_len = size.width * size.height;
        let mut area = 0;
        for (plane, start, width, height) in [
            (0, 0, size.width, size.height),
            (1, y_len, size.width / 2, size.height / 2),
        ] {
            let c = plane + 1;
            let prev = &old[start..start + size.width * height];
            let next = &new[start..start + size.width * height];
            if prev == next {
                continue;
            }
            for y in (0..height).step_by(TILE) {
                for x in (0..width).step_by(TILE) {
                    let w = TILE.min(width - x);
                    let h = TILE.min(height - y);
                    let (mut x0, mut x1, mut y0, mut y1) = (w, 0, h, 0);
                    for dy in 0..h {
                        let i = (y + dy) * size.width + x * c;
                        let a = &prev[i..i + w * c];
                        let b = &next[i..i + w * c];
                        if a == b {
                            continue;
                        }
                        let first = a.iter().zip(b).position(|(p, q)| p != q).unwrap() / c;
                        let last = a.iter().zip(b).rposition(|(p, q)| p != q).unwrap() / c;
                        x0 = x0.min(first);
                        x1 = x1.max(last);
                        y0 = y0.min(dy);
                        y1 = dy;
                    }
                    if y0 < h {
                        let mut rect = Rect {
                            plane,
                            detail: false,
                            x: x + x0,
                            y: y + y0,
                            w: x1 - x0 + 1,
                            h: y1 - y0 + 1,
                        };
                        rect.detail = contains_flat_run(next, size.width, rect);
                        area += rect.bytes(1);
                        if area > size.frame_len() / 8 {
                            return Ok(None);
                        }
                        self.rects.push(rect);
                    }
                }
            }
        }
        for step in STEPS {
            self.raw.clear();
            for &r in &self.rects {
                let finer = r.detail && step > 4;
                self.raw.push(r.plane as u8 | if finer { 0x80 } else { 0 });
                self.raw.extend_from_slice(&(r.x as u16).to_le_bytes());
                self.raw.extend_from_slice(&(r.y as u16).to_le_bytes());
                self.raw.extend_from_slice(&[r.w as u8, r.h as u8]);
                let c = r.channels();
                let data = &new[r.plane * y_len..];
                let step = r.sample_step(step);
                for dy in (0..r.h).step_by(step) {
                    if step == 1 {
                        let p = (r.y + dy) * size.width + r.x * c;
                        self.raw.extend_from_slice(&data[p..p + r.w * c]);
                        continue;
                    }
                    for dx in (0..r.w).step_by(step) {
                        let (w, h) = (step.min(r.w - dx), step.min(r.h - dy));
                        let mut sum = [0u32; 2];
                        for yy in 0..h {
                            let p = (r.y + dy + yy) * size.width + (r.x + dx) * c;
                            for pixel in data[p..p + w * c].chunks_exact(c) {
                                for ch in 0..c {
                                    sum[ch] += u32::from(pixel[ch]);
                                }
                            }
                        }
                        let n = (w * h) as u32;
                        let quantum = if step >= 4 { 4 } else { 1 };
                        self.raw.extend(sum[..c].iter().map(|v| {
                            let mean = (v + n / 2) / n;
                            (((mean + quantum / 2) / quantum) * quantum).min(255) as u8
                        }));
                    }
                }
            }
            let compressed = self.compressor.compress(&self.raw)?;
            if compressed.len() + super::DELTA_HEADER + super::HEADER <= self.budget {
                return Ok(Some((step as u8, compressed)));
            }
        }
        Ok(None)
    }
}

pub(super) struct Reader {
    decompressor: Decompressor<'static>,
    raw: Vec<u8>,
    rects: Vec<(Rect, usize)>,
}
impl Reader {
    pub fn spatial_key(
        &mut self,
        size: Nv12Size,
        canvas: &mut [u8],
        step: usize,
        bytes: &[u8],
    ) -> Result<(), CodecError> {
        if !KEY_STEPS.contains(&step) {
            return Err(CodecError::Invalid("viewport key sample size"));
        }
        let n = sample_len(size, step);
        if bytes.len() > zstd::zstd_safe::compress_bound(n)
            || zstd::zstd_safe::find_frame_compressed_size(bytes).ok() != Some(bytes.len())
        {
            return Err(CodecError::Invalid("viewport key payload"));
        }
        self.raw.resize(n, 0);
        if self
            .decompressor
            .decompress_to_buffer(bytes, &mut self.raw[..])?
            != n
        {
            return Err(CodecError::Invalid("viewport key raster size"));
        }
        let mut i = 0;
        for (c, start, w, h) in [
            (1, 0, size.width, size.height),
            (2, size.width * size.height, size.width / 2, size.height / 2),
        ] {
            let plane = &mut canvas[start..];
            for y in (0..h).step_by(step) {
                for x in (0..w).step_by(step) {
                    let (cols, rows) = (step.min(w - x), step.min(h - y));
                    let sample = &self.raw[i..i + c];
                    for yy in 0..rows {
                        let p = (y + yy) * size.width + x * c;
                        for pixel in plane[p..p + cols * c].chunks_exact_mut(c) {
                            pixel.copy_from_slice(sample);
                        }
                    }
                    i += c;
                }
            }
        }
        Ok(())
    }
    pub fn new() -> Result<Self, CodecError> {
        let mut decompressor = Decompressor::new()?;
        decompressor.set_parameter(zstd::zstd_safe::DParameter::WindowLogMax(24))?;
        Ok(Self {
            decompressor,
            raw: Vec::new(),
            rects: Vec::new(),
        })
    }
    pub fn apply(
        &mut self,
        size: Nv12Size,
        canvas: &mut [u8],
        step: usize,
        compressed: &[u8],
    ) -> Result<(), CodecError> {
        let tiles_y = size.width.div_ceil(TILE) * size.height.div_ceil(TILE);
        let tiles_uv = (size.width / 2).div_ceil(TILE) * (size.height / 2).div_ceil(TILE);
        let limit = size.frame_len() / 8 + (tiles_y + tiles_uv) * META;
        if !STEPS.contains(&step)
            || compressed.len() > zstd::zstd_safe::compress_bound(limit)
            || zstd::zstd_safe::find_frame_compressed_size(compressed).ok()
                != Some(compressed.len())
        {
            return Err(CodecError::Invalid("viewport patch compression or step"));
        }
        // Pass a slice of the current frame's actual bound, irrespective of retained capacity.
        self.raw.resize(limit, 0);
        let n = self
            .decompressor
            .decompress_to_buffer(compressed, &mut self.raw[..])?;
        let raw = &self.raw[..n];
        self.rects.clear();
        let (mut i, mut area, mut last_tile) = (0, 0, None);
        while i < raw.len() {
            let head = raw
                .get(i..i + META)
                .ok_or(CodecError::Invalid("short viewport rectangle"))?;
            let r = Rect {
                plane: (head[0] & 0x7f) as usize,
                detail: head[0] & 0x80 != 0,
                x: u16::from_le_bytes([head[1], head[2]]) as usize,
                y: u16::from_le_bytes([head[3], head[4]]) as usize,
                w: head[5] as usize,
                h: head[6] as usize,
            };
            if r.plane > 1 || r.w == 0 || r.h == 0 || (r.detail && (r.plane != 0 || step <= 4)) {
                return Err(CodecError::Invalid("invalid viewport rectangle"));
            }
            let c = r.channels();
            if r.x + r.w > size.width / c
                || r.y + r.h > size.height / c
                || r.x / TILE != (r.x + r.w - 1) / TILE
                || r.y / TILE != (r.y + r.h - 1) / TILE
            {
                return Err(CodecError::Invalid("viewport rectangle outside tile"));
            }
            let tile =
                r.plane * tiles_y + r.y / TILE * (size.width / c).div_ceil(TILE) + r.x / TILE;
            area += r.bytes(1);
            i += META;
            if last_tile.is_some_and(|last| tile <= last)
                || area > size.frame_len() / 8
                || i + r.bytes(step) > n
            {
                return Err(CodecError::Invalid(
                    "viewport rectangle order, area or length",
                ));
            }
            last_tile = Some(tile);
            self.rects.push((r, i));
            i += r.bytes(step);
        }
        // All records have passed validation before the retained reference is touched.
        for &(r, mut i) in &self.rects {
            let step = r.sample_step(step);
            let c = r.channels();
            let plane = &mut canvas[r.plane * size.width * size.height..];
            for dy in (0..r.h).step_by(step) {
                if step == 1 {
                    let p = (r.y + dy) * size.width + r.x * c;
                    plane[p..p + r.w * c].copy_from_slice(&raw[i..i + r.w * c]);
                    i += r.w * c;
                    continue;
                }
                for dx in (0..r.w).step_by(step) {
                    let (w, h) = (step.min(r.w - dx), step.min(r.h - dy));
                    for yy in 0..h {
                        let p = (r.y + dy + yy) * size.width + (r.x + dx) * c;
                        for pixel in plane[p..p + w * c].chunks_exact_mut(c) {
                            pixel.copy_from_slice(&raw[i..i + c]);
                        }
                    }
                    i += c;
                }
            }
        }
        Ok(())
    }
}
