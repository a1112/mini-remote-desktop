//! Absolute pixel updates in a stabilized NV12 canvas. The preceding display
//! timestamp is carried by the outer stream, so gaps require a new anchor.
use super::{CodecError, Nv12Size};
use zstd::bulk::{Compressor, Decompressor};

const TILE: usize = 32;
const META: usize = 7;
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Layout {
    Interleaved,
    Columns32,
    Columns64,
    Columns128,
}
impl Layout {
    pub fn tile(self) -> usize {
        match self {
            Self::Interleaved | Self::Columns32 => TILE,
            Self::Columns64 => 64,
            Self::Columns128 => 128,
        }
    }
    fn area_limit(self, size: Nv12Size) -> usize {
        size.frame_len() / if self.tile() == TILE { 8 } else { 2 }
    }
}
const STEPS: [usize; 10] = [1, 2, 3, 4, 6, 8, 12, 16, 24, 32];
const KEY_STEPS: [usize; 7] = [4, 6, 8, 10, 12, 16, 24];
const LINEAR_KEY_STEPS: [usize; 10] = [4, 6, 8, 10, 12, 16, 24, 32, 48, 64];
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum KeyFilter {
    Blocks,
    Linear,
}
impl KeyFilter {
    fn steps(self) -> &'static [usize] {
        match self {
            Self::Blocks => &KEY_STEPS,
            Self::Linear => &LINEAR_KEY_STEPS,
        }
    }
}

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
    tight_compressor: Option<Compressor<'static>>,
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
        filter: KeyFilter,
    ) -> Result<Option<(u8, Vec<u8>)>, CodecError> {
        for &step in filter.steps() {
            // Avoid repeated full-image filtering when even fourfold compression
            // of the sampled raster would exceed the allowed independent burst.
            if sample_len(size, step) > max_bytes.saturating_mul(4)
                && Some(&step) != filter.steps().last()
            {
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
            tight_compressor: None,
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
        self.encode_with_overhead(
            size,
            old,
            new,
            super::DELTA_HEADER + super::HEADER,
            Layout::Interleaved,
        )
    }
    pub fn encode_with_overhead(
        &mut self,
        size: Nv12Size,
        old: &[u8],
        new: &[u8],
        overhead: usize,
        layout: Layout,
    ) -> Result<Option<(u8, Vec<u8>)>, CodecError> {
        if overhead >= self.budget {
            return Ok(None);
        }
        self.rects.clear();
        let tile = layout.tile();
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
            for y in (0..height).step_by(tile) {
                for x in (0..width).step_by(tile) {
                    let w = tile.min(width - x);
                    let h = tile.min(height - y);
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
                        if area > layout.area_limit(size) {
                            return Ok(None);
                        }
                        self.rects.push(rect);
                    }
                }
            }
        }
        for step in STEPS {
            if tile > TILE && step < 8 {
                continue;
            }
            self.raw.clear();
            let count = self.rects.len();
            if layout != Layout::Interleaved {
                self.raw.extend_from_slice(&(count as u16).to_le_bytes());
                self.raw.resize(2 + META * count, 0);
            }
            for (i, &r) in self.rects.iter().enumerate() {
                let finer = r.detail && step > 4;
                let [xl, xh] = (r.x as u16).to_le_bytes();
                let [yl, yh] = (r.y as u16).to_le_bytes();
                let head = [
                    r.plane as u8 | if finer { 0x80 } else { 0 },
                    xl,
                    xh,
                    yl,
                    yh,
                    r.w as u8,
                    r.h as u8,
                ];
                match layout {
                    Layout::Interleaved => self.raw.extend_from_slice(&head),
                    _ => {
                        for (col, v) in head.into_iter().enumerate() {
                            self.raw[2 + col * count + i] = v;
                        }
                    }
                }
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
                        let quantum = if tile > TILE && step >= 8 {
                            16
                        } else if step >= 4 {
                            4
                        } else {
                            1
                        };
                        self.raw.extend(sum[..c].iter().map(|v| {
                            let mean = (v + n / 2) / n;
                            (((mean + quantum / 2) / quantum) * quantum).min(255) as u8
                        }));
                    }
                }
            }
            let compressed = self.compressor.compress(&self.raw)?;
            if compressed.len() + overhead <= self.budget {
                return Ok(Some((step as u8, compressed)));
            }
            if layout != Layout::Interleaved
                && step >= 4
                && self.raw.len() <= 96 * 1024
                && compressed.len() + overhead <= self.budget.saturating_mul(5) / 4
            {
                if self.tight_compressor.is_none() {
                    self.tight_compressor = Some(Compressor::new(8)?);
                }
                let smaller = self
                    .tight_compressor
                    .as_mut()
                    .unwrap()
                    .compress(&self.raw)?;
                if smaller.len() + overhead <= self.budget {
                    return Ok(Some((step as u8, smaller)));
                }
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
// The midpoint of the shorter right/bottom edge cell has a distinct spacing.
fn axis(length: usize, step: usize) -> Vec<(usize, usize, u16)> {
    let centers: Vec<_> = (0..length)
        .step_by(step)
        .map(|i| i + (i + step).min(length) - 1)
        .collect();
    let mut lo = 0;
    (0..length)
        .map(|x| {
            let x = 2 * x;
            while lo + 1 < centers.len() && centers[lo + 1] <= x {
                lo += 1;
            }
            let hi = (lo + 1).min(centers.len() - 1);
            let weight = if hi == lo || x <= centers[lo] {
                0
            } else {
                let span = centers[hi] - centers[lo];
                (256 * (x - centers[lo]) + span / 2) / span
            };
            (lo, hi, weight as u16)
        })
        .collect()
}
fn blend(a: u8, b: u8, weight: u16) -> u8 {
    ((u16::from(a) * (256 - weight) + u16::from(b) * weight + 128) >> 8) as u8
}
fn expand_linear(samples: &[u8], out: &mut [u8], w: usize, h: usize, c: usize, step: usize) {
    let cols = w.div_ceil(step);
    let rows = h.div_ceil(step);
    let pitch = w * c;
    let mut expanded = vec![0; pitch * rows];
    let horizontal = axis(w, step);
    for (source, row) in samples
        .chunks_exact(cols * c)
        .zip(expanded.chunks_exact_mut(pitch))
    {
        for (&(lo, hi, weight), pixel) in horizontal.iter().zip(row.chunks_exact_mut(c)) {
            for ch in 0..c {
                pixel[ch] = blend(source[lo * c + ch], source[hi * c + ch], weight);
            }
        }
    }
    for ((lo, hi, weight), row) in axis(h, step).into_iter().zip(out.chunks_exact_mut(pitch)) {
        let top = &expanded[lo * pitch..(lo + 1) * pitch];
        let bottom = &expanded[hi * pitch..(hi + 1) * pitch];
        for ((o, &a), &b) in row.iter_mut().zip(top).zip(bottom) {
            *o = blend(a, b, weight);
        }
    }
}

impl Reader {
    pub fn spatial_key(
        &mut self,
        size: Nv12Size,
        canvas: &mut [u8],
        step: usize,
        bytes: &[u8],
        filter: KeyFilter,
    ) -> Result<(), CodecError> {
        if !filter.steps().contains(&step) {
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
            let plane = &mut canvas[start..start + w * h * c];
            if filter == KeyFilter::Linear {
                let n = w.div_ceil(step) * h.div_ceil(step) * c;
                expand_linear(&self.raw[i..i + n], plane, w, h, c, step);
                i += n;
                continue;
            }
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
        self.apply_layout(size, canvas, step, compressed, Layout::Interleaved)
    }
    pub fn apply_layout(
        &mut self,
        size: Nv12Size,
        canvas: &mut [u8],
        step: usize,
        compressed: &[u8],
        layout: Layout,
    ) -> Result<(), CodecError> {
        let tile_size = layout.tile();
        let tiles_y = size.width.div_ceil(tile_size) * size.height.div_ceil(tile_size);
        let tiles_uv = (size.width / 2).div_ceil(tile_size) * (size.height / 2).div_ceil(tile_size);
        let limit = layout.area_limit(size)
            + (tiles_y + tiles_uv) * META
            + if layout != Layout::Interleaved { 2 } else { 0 };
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
        let count = if layout != Layout::Interleaved {
            let n = raw
                .first_chunk::<2>()
                .ok_or(CodecError::Invalid("short rectangle columns"))?;
            let count = usize::from(u16::from_le_bytes(*n));
            if count > tiles_y + tiles_uv || 2 + META * count > raw.len() {
                return Err(CodecError::Invalid("rectangle column count"));
            }
            Some(count)
        } else {
            None
        };
        let (mut i, mut area, mut last_tile) = (count.map_or(0, |v| 2 + META * v), 0, None);
        while count.map_or(i < n, |c| self.rects.len() < c) {
            let head: [u8; META] = if let Some(count) = count {
                std::array::from_fn(|col| raw[2 + col * count + self.rects.len()])
            } else {
                let v = raw
                    .get(i..i + META)
                    .ok_or(CodecError::Invalid("short viewport rectangle"))?;
                i += META;
                v.try_into().unwrap()
            };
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
                || r.x / tile_size != (r.x + r.w - 1) / tile_size
                || r.y / tile_size != (r.y + r.h - 1) / tile_size
            {
                return Err(CodecError::Invalid("viewport rectangle outside tile"));
            }
            let tile = r.plane * tiles_y
                + r.y / tile_size * (size.width / c).div_ceil(tile_size)
                + r.x / tile_size;
            area += r.bytes(1);
            if last_tile.is_some_and(|last| tile <= last)
                || area > layout.area_limit(size)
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
        if i != n {
            return Err(CodecError::Invalid("trailing viewport patch bytes"));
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
