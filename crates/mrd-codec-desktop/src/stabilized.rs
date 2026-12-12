//! Explicitly negotiated motion stabilization for ordered desktop streams.
//! Every message carries its absolute viewport. Changes in both planes,
//! including occlusions, are represented by the base stream or spatial updates.
use super::hybrid::{HybridDecoder, HybridEncoder, HybridError, Mode as BaseMode, Picture};
use super::{CodecError, Nv12Size};
use mrd_pipeline_core::{CapturedFrame, FramePixelFormat};
use openh264::formats::YUVSource;

const MAGIC: &[u8; 4] = b"MVP1";
const HEADER: usize = 8;
const DELTA_MAGIC: &[u8; 4] = b"MVD1";
const DELTA_HEADER: usize = 21;
const KEY_MAGIC: &[u8; 4] = b"MVK1";
const LINEAR_KEY_MAGIC: &[u8; 4] = b"MVK2";
const KEY_HEADER: usize = 17;
mod patch;
mod regions;
pub use regions::RegionalStats;
#[cfg(test)]
mod tests;
const SEARCH: i32 = 24;
const LANDMARKS: usize = 24;
type Shift = (i32, i32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Desktop,
    H264,
    MotionPatch,
    SpatialKey,
}

impl From<BaseMode> for Mode {
    fn from(mode: BaseMode) -> Self {
        match mode {
            BaseMode::Desktop => Self::Desktop,
            BaseMode::H264 => Self::H264,
        }
    }
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
struct Origin {
    x: usize,
    y: usize,
}

impl Origin {
    fn step(&mut self, size: Nv12Size, (dx, dy): Shift) {
        self.x = (self.x as i32 + dx).rem_euclid(size.width as i32) as usize;
        self.y = (self.y as i32 + dy).rem_euclid(size.height as i32) as usize;
    }
    fn plane(self, chroma: bool) -> (usize, usize) {
        if chroma {
            (self.x / 2 * 2, self.y / 2)
        } else {
            (self.x, self.y)
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Landmark {
    index: usize,
    top: [u8; 8],
    bottom: [u8; 8],
}

fn find_shift(size: Nv12Size, prev: &[u8], now: &[u8], hint: Shift) -> Option<Shift> {
    let (w, h) = (size.width, size.height);
    let radius = SEARCH.min((w.min(h) / 8) as i32);
    let margin = radius as usize + 8;
    if prev.len() != now.len() || w <= 2 * margin || h <= 2 * margin {
        return None;
    }
    let mut points = [Landmark::default(); LANDMARKS];
    let mut count = 0;
    for gy in 0..4 {
        for gx in 0..6 {
            let x = margin + (2 * gx + 1) * (w - 2 * margin) / 12;
            let y = margin + (2 * gy + 1) * (h - 2 * margin) / 8;
            let pos = y * w + x;
            let top: [u8; 8] = now[pos..pos + 8].try_into().unwrap();
            let bottom: [u8; 8] = now[pos + 2 * w..pos + 2 * w + 8].try_into().unwrap();
            let (mut low, mut high) = (u8::MAX, u8::MIN);
            for &v in top.iter().chain(&bottom) {
                low = low.min(v);
                high = high.max(v);
            }
            if high - low >= 12 {
                points[count] = Landmark {
                    index: pos,
                    top,
                    bottom,
                };
                count += 1;
            }
        }
    }
    if count < 4 {
        return None;
    }
    let points = &points[..count];
    let needed = (3 * count).div_ceil(4);
    let votes = |(dx, dy): Shift| {
        let offset = dy as isize * w as isize + dx as isize;
        let mut matches = 0;
        for (i, p) in points.iter().enumerate() {
            let pos = p.index.wrapping_add_signed(offset);
            if prev[pos..pos + 8] == p.top && prev[pos + 2 * w..pos + 2 * w + 8] == p.bottom {
                matches += 1;
            }
            if matches + count - i - 1 < needed {
                break;
            }
        }
        matches
    };
    if votes(hint) >= needed {
        return Some(hint);
    }
    if hint != (0, 0) && votes((0, 0)) >= needed {
        return Some((0, 0));
    }
    let mut best = None;
    let mut best_score = (0, i32::MIN);
    for dy in -radius..=radius {
        for dx in -radius..=radius {
            let n = votes((dx, dy));
            let score = (n, -(dx * dx + dy * dy));
            if n >= needed && score > best_score {
                best_score = score;
                best = Some((dx, dy));
            }
        }
    }
    best
}

// The two spans per row are a reversible permutation. NV12 offsets always
// keep a U/V pair together, including when the luma offset is odd.
fn copy_plane(
    src: &[u8],
    stride: usize,
    dst: &mut [u8],
    width: usize,
    (x, y): (usize, usize),
    inverse: bool,
) {
    let rows = dst.len() / width;
    let (x, y) = if inverse {
        ((width - x) % width, (rows - y) % rows)
    } else {
        (x, y)
    };
    if x == 0 && y == 0 && stride == width {
        dst.copy_from_slice(&src[..dst.len()]);
        return;
    }
    for (row, out) in dst.chunks_exact_mut(width).enumerate() {
        let read = (row + y) % rows * stride;
        let source = &src[read..read + width];
        let (left, right) = out.split_at_mut(width - x);
        left.copy_from_slice(&source[x..]);
        right.copy_from_slice(&source[..x]);
    }
}

fn rotate_nv12(
    size: Nv12Size,
    data: &[u8],
    pitch: usize,
    dst: &mut [u8],
    origin: Origin,
    inverse: bool,
) -> Result<(), CodecError> {
    if pitch < size.width
        || pitch
            .checked_mul(size.height + size.height / 2)
            .is_none_or(|len| data.len() < len)
        || dst.len() != size.frame_len()
    {
        return Err(CodecError::Invalid("viewport NV12 plane geometry"));
    }
    let (y, uv) = data.split_at(pitch * size.height);
    let (out_y, out_uv) = dst.split_at_mut(size.width * size.height);
    copy_plane(y, pitch, out_y, size.width, origin.plane(false), inverse);
    copy_plane(uv, pitch, out_uv, size.width, origin.plane(true), inverse);
    Ok(())
}

pub struct StabilizedEncoder {
    size: Nv12Size,
    inner: HybridEncoder,
    previous_input: Vec<u8>,
    stable: CapturedFrame,
    origin: Origin,
    hint: Shift,
    last_pts: Option<u64>,
    pub moving_inputs: usize,
    pub uncertain_inputs: usize,
    updates: patch::Writer,
    last_canvas: Vec<u8>,
    ref_pts: Option<u64>,
    last_key: u64,
    in_updates: bool,
    key_budget: Option<usize>,
    link_key_limit: Option<usize>,
    pub replaced_video_keys: usize,
    regions: Option<regions::Encoder>,
    region_active: bool,
}

pub struct ViewportUnit {
    pub bytes: Vec<u8>,
    pub mode: Mode,
    pub is_keyframe: bool,
    pub codec_bytes: usize,
}

fn spatial_unit(
    size: Nv12Size,
    origin: Origin,
    pts: u64,
    step: u8,
    compressed: Vec<u8>,
    filter: patch::KeyFilter,
) -> ViewportUnit {
    let codec_bytes = KEY_HEADER + compressed.len();
    let mut bytes = Vec::with_capacity(HEADER + codec_bytes);
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(&(origin.x as u16).to_le_bytes());
    bytes.extend_from_slice(&(origin.y as u16).to_le_bytes());
    bytes.extend_from_slice(if filter == patch::KeyFilter::Linear {
        LINEAR_KEY_MAGIC
    } else {
        KEY_MAGIC
    });
    bytes.extend_from_slice(&(size.width as u16).to_le_bytes());
    bytes.extend_from_slice(&(size.height as u16).to_le_bytes());
    bytes.extend_from_slice(&pts.to_le_bytes());
    bytes.push(step);
    bytes.extend(compressed);
    ViewportUnit {
        bytes,
        mode: Mode::SpatialKey,
        is_keyframe: true,
        codec_bytes,
    }
}

impl StabilizedEncoder {
    pub fn new(
        size: Nv12Size,
        inner: HybridEncoder,
        bps: u32,
        fps: u32,
    ) -> Result<Self, CodecError> {
        if !inner.supports_viewport(size) {
            return Err(CodecError::Geometry);
        }
        Ok(Self {
            size,
            inner,
            previous_input: Vec::new(),
            stable: CapturedFrame::from_cpu(
                size.width,
                size.height,
                FramePixelFormat::Nv12,
                0,
                vec![0; size.frame_len()],
            ),
            origin: Origin::default(),
            hint: (0, 0),
            last_pts: None,
            moving_inputs: 0,
            uncertain_inputs: 0,
            updates: patch::Writer::new(bps, fps)?,
            last_canvas: Vec::new(),
            ref_pts: None,
            last_key: 0,
            in_updates: false,
            key_budget: None,
            link_key_limit: None,
            replaced_video_keys: 0,
            regions: None,
            region_active: false,
        })
    }

    pub fn inner(&self) -> &HybridEncoder {
        &self.inner
    }
    /// Both peers must enable this optional field extension before the first input.
    pub fn enable_regional_motion(&mut self) -> Result<(), CodecError> {
        if self.last_pts.is_some() {
            return Err(CodecError::Invalid("regional profile already started"));
        }
        if self.regions.is_none() {
            self.regions = Some(regions::Encoder::new(self.size)?);
        }
        Ok(())
    }
    pub fn regional_stats(&self) -> Option<&RegionalStats> {
        self.regions.as_ref().map(|r| &r.stats)
    }

    fn remember(&mut self, frame: &CapturedFrame) {
        self.previous_input.clear();
        let len = if self.regions.is_some() {
            frame.data.len()
        } else {
            self.size.width * self.size.height
        };
        self.previous_input.extend_from_slice(&frame.data[..len]);
        self.last_pts = Some(frame.timestamp_us);
    }

    fn try_regional(
        &mut self,
        frame: &CapturedFrame,
        force_key: bool,
    ) -> Result<Option<ViewportUnit>, CodecError> {
        let key_budget = self.budgets().1;
        let Some(r) = &mut self.regions else {
            return Ok(None);
        };
        let Some(base) = self.ref_pts.filter(|pts| Some(*pts) == self.last_pts) else {
            return Ok(None);
        };
        let size = self.size;
        if !r.detect(size, &self.previous_input, &frame.data) {
            return Ok(None);
        }
        let age = frame.timestamp_us - self.last_key;
        let refresh = force_key || age >= super::REFRESH_US;
        let patch = if refresh {
            None
        } else {
            r.encode(size, &self.previous_input, frame, base, &mut self.updates)?
        };
        let unit = if let Some(unit) = patch {
            unit
        } else {
            let Some(burst) = key_budget else {
                return Ok(None);
            };
            // Repeated repairs fit an ordinary update. A separate burst is
            // available after one second, on periodic refresh or on request.
            let budget = if refresh || age >= 1_000_000 {
                burst
            } else {
                self.updates.budget().min(burst)
            };
            let filter = patch::KeyFilter::Linear;
            let Some((step, bytes)) =
                self.updates
                    .spatial_key(size, &frame.data, budget, filter)?
            else {
                return Ok(None);
            };
            self.last_key = frame.timestamp_us;
            self.last_canvas.clear();
            self.last_canvas.extend_from_slice(&frame.data);
            r.stats.repair_keys += usize::from(!refresh);
            spatial_unit(
                size,
                Origin::default(),
                frame.timestamp_us,
                step,
                bytes,
                filter,
            )
        };
        self.region_active = !unit.is_keyframe;
        self.in_updates = true;
        self.origin = Origin::default();
        self.hint = (0, 0);
        self.ref_pts = Some(frame.timestamp_us);
        self.remember(frame);
        Ok(Some(unit))
    }
    /// Allow an independently decodable spatial reference within a single burst.
    pub fn set_spatial_key_budget(&mut self, bytes: usize) {
        self.key_budget = Some(bytes);
    }
    pub fn budgets(&self) -> (usize, Option<usize>) {
        (
            self.updates.budget(),
            self.key_budget
                .map(|b| self.link_key_limit.map_or(b, |cap| b.min(cap))),
        )
    }
    pub fn set_link_capacity(
        &mut self,
        kbps: u32,
        fps: u32,
        compact_desktop_keys: bool,
    ) -> Result<(), CodecError> {
        if kbps == 0 || fps == 0 {
            return Err(CodecError::Invalid("viewport link capacity"));
        }
        if compact_desktop_keys {
            self.inner.set_link_capacity(kbps, fps)?;
        }
        self.updates.limit_to_link(kbps, fps);
        // A single independent reference may occupy two source intervals.
        self.link_key_limit = Some((u64::from(kbps) * 1000 / (4 * u64::from(fps))) as usize);
        Ok(())
    }

    pub fn encode(
        &mut self,
        frame: &CapturedFrame,
        force_key: bool,
    ) -> Result<Option<ViewportUnit>, HybridError> {
        let size = self.size;
        let (_, key_budget) = self.budgets();
        if (frame.width, frame.height) != (size.width, size.height)
            || frame.pixel_format != FramePixelFormat::Nv12
            || frame.data.len() != size.frame_len()
            || self.last_pts.is_some_and(|prev| prev >= frame.timestamp_us)
        {
            return Err(CodecError::Invalid("viewport source or timestamp").into());
        }
        if let Some(unit) = self.try_regional(frame, force_key)? {
            return Ok(Some(unit));
        }
        if self.region_active && self.last_pts == self.ref_pts {
            self.inner.probe_desktop_on_next_input();
        }
        let force_key = force_key || self.region_active;
        let previously_panning = self.in_updates && self.hint != (0, 0);
        let y = &frame.data[..size.width * size.height];
        if self.last_pts.is_some() {
            if let Some(shift) = find_shift(size, &self.previous_input[..y.len()], y, self.hint) {
                self.hint = shift;
                self.origin.step(size, shift);
                self.moving_inputs += usize::from(shift != (0, 0));
            } else {
                self.uncertain_inputs += 1;
                self.origin = Origin::default();
                self.hint = (0, 0);
            }
        }
        self.remember(frame);
        let input = if self.origin == Origin::default() {
            frame
        } else {
            rotate_nv12(
                size,
                &frame.data,
                size.width,
                &mut self.stable.data,
                self.origin,
                true,
            )?;
            self.stable.timestamp_us = frame.timestamp_us;
            &self.stable
        };
        let prefix = |buf: &mut Vec<u8>| {
            buf.extend_from_slice(MAGIC);
            buf.extend_from_slice(&(self.origin.x as u16).to_le_bytes());
            buf.extend_from_slice(&(self.origin.y as u16).to_le_bytes());
        };
        if let Some(base) = self.ref_pts {
            if !force_key
                && self.hint != (0, 0)
                && frame.timestamp_us - self.last_key < super::REFRESH_US
            {
                if let Some((step, compressed)) =
                    self.updates.encode(size, &self.last_canvas, &input.data)?
                {
                    let codec_bytes = DELTA_HEADER + compressed.len();
                    let mut bytes = Vec::with_capacity(HEADER + codec_bytes);
                    prefix(&mut bytes);
                    bytes.extend_from_slice(DELTA_MAGIC);
                    bytes.extend_from_slice(&base.to_le_bytes());
                    bytes.extend_from_slice(&frame.timestamp_us.to_le_bytes());
                    bytes.push(step);
                    bytes.extend(compressed);
                    self.last_canvas.copy_from_slice(&input.data);
                    self.ref_pts = Some(frame.timestamp_us);
                    self.in_updates = true;
                    return Ok(Some(ViewportUnit {
                        bytes,
                        mode: Mode::MotionPatch,
                        is_keyframe: false,
                        codec_bytes,
                    }));
                }
            }
        }
        let next_key = key_budget.is_some()
            && self.in_updates
            && self.hint != (0, 0)
            && (force_key || frame.timestamp_us - self.last_key >= super::REFRESH_US);
        let encoded = if next_key {
            None
        } else {
            Some(self.inner.encode(input, force_key || self.in_updates)?)
        };
        if let Some(budget) = key_budget {
            let cut_after_pan = previously_panning
                && self.hint == (0, 0)
                && frame.timestamp_us - self.last_key >= 1_000_000;
            let native = encoded.as_ref().and_then(Option::as_ref);
            let replace_video = ((!self.in_updates
                && (self.ref_pts.is_none() || self.hint != (0, 0)))
                || cut_after_pan)
                && native.is_some_and(|u| {
                    u.mode == BaseMode::H264 && u.is_keyframe && HEADER + u.bytes.len() > budget
                });
            if next_key || replace_video || (cut_after_pan && native.is_none()) {
                let filter = if self.regions.is_some() {
                    patch::KeyFilter::Linear
                } else {
                    patch::KeyFilter::Blocks
                };
                if let Some((step, compressed)) =
                    self.updates
                        .spatial_key(size, &input.data, budget, filter)?
                {
                    self.in_updates = true;
                    self.region_active = false;
                    self.last_key = frame.timestamp_us;
                    self.ref_pts = Some(frame.timestamp_us);
                    self.last_canvas.clear();
                    self.last_canvas.extend_from_slice(&input.data);
                    self.replaced_video_keys += usize::from(replace_video);
                    return Ok(Some(spatial_unit(
                        size,
                        self.origin,
                        frame.timestamp_us,
                        step,
                        compressed,
                        filter,
                    )));
                }
            }
        }
        let Some(unit) = (match encoded {
            Some(unit) => unit,
            None => self.inner.encode(input, true)?,
        }) else {
            return Ok(None);
        };
        if self.in_updates && !unit.is_keyframe {
            return Err(CodecError::NeedKeyframe.into());
        }
        self.in_updates = false;
        self.region_active = false;
        if unit.is_keyframe {
            self.last_key = frame.timestamp_us;
        }
        self.ref_pts = (unit.mode == BaseMode::H264).then_some(frame.timestamp_us);
        if self.ref_pts.is_some() {
            self.last_canvas.clear();
            self.last_canvas.extend_from_slice(&input.data);
        }
        let mut bytes = Vec::with_capacity(HEADER + unit.bytes.len());
        prefix(&mut bytes);
        bytes.extend_from_slice(&unit.bytes);
        Ok(Some(ViewportUnit {
            bytes,
            mode: unit.mode.into(),
            is_keyframe: unit.is_keyframe,
            codec_bytes: unit.codec_len(),
        }))
    }
}

pub struct StabilizedDecoder {
    size: Nv12Size,
    inner: HybridDecoder,
    output: Vec<u8>,
    canvas: Vec<u8>,
    updates: patch::Reader,
    last_pts: Option<u64>,
    last_mode: Option<Mode>,
    pub shifted_outputs: usize,
    pub exact_updates: usize,
    pub sampled_updates: usize,
    pub spatial_key_steps: std::collections::BTreeMap<u8, usize>,
    regions: Option<regions::Decoder>,
    region_active: bool,
}

pub struct ViewportPicture<'a> {
    pub timestamp_us: u64,
    pub nv12: &'a [u8],
    pub mode: Mode,
    pub native_timestamp: Option<u64>,
}

impl StabilizedDecoder {
    pub fn new(size: Nv12Size, inner: HybridDecoder) -> Result<Self, CodecError> {
        if !inner.supports_viewport(size) {
            return Err(CodecError::Geometry);
        }
        Ok(Self {
            size,
            inner,
            output: vec![0; size.frame_len()],
            canvas: vec![0; size.frame_len()],
            updates: patch::Reader::new()?,
            last_pts: None,
            last_mode: None,
            shifted_outputs: 0,
            exact_updates: 0,
            sampled_updates: 0,
            spatial_key_steps: Default::default(),
            regions: None,
            region_active: false,
        })
    }
    pub fn inner(&self) -> &HybridDecoder {
        &self.inner
    }
    pub fn enable_regional_motion(&mut self) -> Result<(), CodecError> {
        if self.last_pts.is_some() {
            return Err(CodecError::Invalid("regional profile already started"));
        }
        if self.regions.is_none() {
            self.regions = Some(regions::Decoder::new(self.size)?);
        }
        Ok(())
    }
    pub fn decoded_regional_updates(&self) -> usize {
        self.regions.as_ref().map_or(0, |r| r.frames)
    }
    pub fn flush_is_empty(&mut self) -> Result<bool, HybridError> {
        Ok(self.inner.flush_video()?.is_empty())
    }
    pub fn decode(&mut self, wire: &[u8]) -> Result<Option<ViewportPicture<'_>>, HybridError> {
        if wire.starts_with(regions::MAGIC) {
            let r = self
                .regions
                .as_mut()
                .ok_or(CodecError::Invalid("regional format not selected"))?;
            if !matches!(
                self.last_mode,
                Some(Mode::MotionPatch | Mode::SpatialKey | Mode::H264)
            ) {
                return Err(CodecError::NeedKeyframe.into());
            }
            let (pts, step) = r.decode(
                self.size,
                &mut self.output,
                self.last_pts,
                wire,
                &mut self.updates,
            )?;
            self.last_pts = Some(pts);
            self.last_mode = Some(Mode::MotionPatch);
            self.region_active = true;
            self.exact_updates += usize::from(step == 1);
            self.sampled_updates += usize::from(step != 1);
            return Ok(Some(ViewportPicture {
                timestamp_us: pts,
                nv12: &self.output,
                mode: Mode::MotionPatch,
                native_timestamp: None,
            }));
        }
        if wire.len() <= HEADER
            || wire.len() > self.size.max_packet_len() + HEADER + 13
            || &wire[..4] != MAGIC
        {
            return Err(CodecError::Invalid("viewport header or length").into());
        }
        let origin = Origin {
            x: u16::from_le_bytes([wire[4], wire[5]]) as usize,
            y: u16::from_le_bytes([wire[6], wire[7]]) as usize,
        };
        let size = self.size;
        if origin.x >= size.width || origin.y >= size.height {
            return Err(CodecError::Geometry.into());
        }
        let body = &wire[HEADER..];
        let linear = body.starts_with(LINEAR_KEY_MAGIC) && self.regions.is_some();
        let (pts, mode, native_timestamp) = if body.starts_with(KEY_MAGIC) || linear {
            if body.len() <= KEY_HEADER
                || u16::from_le_bytes([body[4], body[5]]) as usize != size.width
                || u16::from_le_bytes([body[6], body[7]]) as usize != size.height
            {
                return Err(CodecError::Invalid("viewport reference geometry").into());
            }
            let pts = u64::from_le_bytes(body[8..16].try_into().unwrap());
            if self.last_pts.is_some_and(|t| pts <= t) {
                return Err(CodecError::Invalid("stale viewport reference").into());
            }
            let step = body[16];
            self.updates.spatial_key(
                size,
                &mut self.canvas,
                usize::from(step),
                &body[KEY_HEADER..],
                if linear {
                    patch::KeyFilter::Linear
                } else {
                    patch::KeyFilter::Blocks
                },
            )?;
            *self.spatial_key_steps.entry(step).or_default() += 1;
            (pts, Mode::SpatialKey, None)
        } else if body.starts_with(DELTA_MAGIC) {
            if body.len() <= DELTA_HEADER {
                return Err(CodecError::Invalid("short viewport update").into());
            }
            let base = u64::from_le_bytes(body[4..12].try_into().unwrap());
            let pts = u64::from_le_bytes(body[12..20].try_into().unwrap());
            if self.region_active
                || self.last_pts != Some(base)
                || pts <= base
                || !matches!(
                    self.last_mode,
                    Some(Mode::H264 | Mode::MotionPatch | Mode::SpatialKey)
                )
            {
                return Err(CodecError::NeedKeyframe.into());
            }
            let step = body[20] as usize;
            self.updates
                .apply(size, &mut self.canvas, step, &body[DELTA_HEADER..])?;
            self.exact_updates += usize::from(step == 1);
            self.sampled_updates += usize::from(step != 1);
            (pts, Mode::MotionPatch, None)
        } else {
            let pts = u64::from_le_bytes(
                body.get(5..13)
                    .ok_or(CodecError::Invalid("short viewport anchor"))?
                    .try_into()
                    .unwrap(),
            );
            if self.last_pts.is_some_and(|t| pts <= t) {
                return Err(CodecError::Invalid("stale viewport picture").into());
            }
            if matches!(self.last_mode, Some(Mode::MotionPatch | Mode::SpatialKey)) {
                self.inner.require_independent();
            }
            let Some(image) = self.inner.decode(body)? else {
                return Ok(None);
            };
            match image.picture {
                Picture::Desktop(d) => {
                    self.canvas.copy_from_slice(d.nv12);
                    (image.timestamp_us, Mode::Desktop, None)
                }
                #[cfg(all(target_os = "macos", feature = "videotoolbox"))]
                Picture::VideoToolbox(v) => {
                    if (v.width, v.height) != (size.width, size.height)
                        || v.timestamp_us != image.timestamp_us
                    {
                        return Err(CodecError::Invalid("native viewport callback").into());
                    }
                    let (data, pitch) = v
                        .cpu_nv12()
                        .ok_or(CodecError::Invalid("native viewport pixel format"))?;
                    rotate_nv12(
                        size,
                        data,
                        pitch,
                        &mut self.canvas,
                        Origin::default(),
                        false,
                    )?;
                    (image.timestamp_us, Mode::H264, Some(v.timestamp_us))
                }
                Picture::H264(v) => {
                    let (ys, us, vs) = v.strides();
                    let (out_y, out_uv) = self.canvas.split_at_mut(size.width * size.height);
                    copy_plane(v.y(), ys, out_y, size.width, (0, 0), false);
                    for (y, row) in out_uv.chunks_exact_mut(size.width).enumerate() {
                        for (x, uv) in row.chunks_exact_mut(2).enumerate() {
                            uv.copy_from_slice(&[v.u()[y * us + x], v.v()[y * vs + x]]);
                        }
                    }
                    (image.timestamp_us, Mode::H264, None)
                }
            }
        };
        rotate_nv12(
            size,
            &self.canvas,
            size.width,
            &mut self.output,
            origin,
            false,
        )?;
        self.shifted_outputs += usize::from(origin != Origin::default());
        self.last_pts = Some(pts);
        self.last_mode = Some(mode);
        self.region_active = false;
        Ok(Some(ViewportPicture {
            timestamp_us: pts,
            nv12: &self.output,
            mode,
            native_timestamp,
        }))
    }
}
