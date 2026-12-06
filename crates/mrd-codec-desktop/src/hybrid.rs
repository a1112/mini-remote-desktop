//! Experimental ordered stream. A sender may move between a lossless desktop
//! reference and low-delay H.264 only at an independently decodable frame.
use super::{
    read_u16, CodecError, DecodedDesktop, DesktopDecoder, DesktopEncoder, Nv12Size, HEADER, KEY,
    MAGIC,
};
use mrd_encode_openh264::OpenH264Encoder;
use mrd_pipeline_core::{CapturedFrame, FramePixelFormat, PipelineError, VideoEncoder};
use openh264::decoder::{DecodedYUV, Decoder};
use thiserror::Error;

const SIGNATURE: &[u8; 4] = b"MDH1";
const PREFIX: usize = 13;
const PROBE_US: u64 = 1_000_000;
const KEY_BURST_BYTES: usize = 64 * 1024;
const DELTA_BUDGET_BYTES: usize = 4 * 1024;
const DESKTOP_BYTES_PER_SECOND: u64 = 500_000 / 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Desktop,
    H264,
}

#[derive(Debug, Error)]
pub enum HybridError {
    #[error(transparent)]
    Desktop(#[from] CodecError),
    #[error(transparent)]
    Encode(#[from] PipelineError),
    #[error(transparent)]
    Decode(#[from] openh264::Error),
}

pub struct StreamUnit {
    pub bytes: Vec<u8>,
    pub mode: Mode,
    pub is_keyframe: bool,
}

impl StreamUnit {
    pub fn codec_len(&self) -> usize {
        self.bytes.len() - PREFIX
    }
    fn new(mode: Mode, pts: u64, key: bool, data: &[u8]) -> Self {
        let mut bytes = Vec::with_capacity(PREFIX + data.len());
        bytes.extend_from_slice(SIGNATURE);
        bytes.push(if mode == Mode::Desktop { 0 } else { 1 });
        bytes.extend_from_slice(&pts.to_le_bytes());
        bytes.extend_from_slice(data);
        Self {
            bytes,
            mode,
            is_keyframe: key,
        }
    }
}

pub struct HybridEncoder {
    size: Nv12Size,
    desktop: DesktopEncoder,
    video: OpenH264Encoder,
    active: Mode,
    video_needs_idr: bool,
    last_rejected: Option<u64>,
    last_pts: Option<u64>,
    sample: Vec<u8>,
    quiet_frames: u32,
    byte_credit: u64,
}

impl HybridEncoder {
    pub fn new(size: Nv12Size, fps: u32, video_bps: u32) -> Result<Self, HybridError> {
        Ok(Self {
            size,
            desktop: DesktopEncoder::new(size)?,
            video: OpenH264Encoder::new_for_desktop(size.width, size.height, fps, video_bps)?,
            active: Mode::Desktop,
            video_needs_idr: true,
            last_rejected: None,
            last_pts: None,
            sample: Vec::new(),
            quiet_frames: 0,
            byte_credit: KEY_BURST_BYTES as u64,
        })
    }

    pub fn encode(
        &mut self,
        frame: &CapturedFrame,
        force_key: bool,
    ) -> Result<Option<StreamUnit>, HybridError> {
        let pts = frame.timestamp_us;
        if frame.width != self.size.width
            || frame.height != self.size.height
            || frame.pixel_format != FramePixelFormat::Nv12
            || frame.data.len() != self.size.frame_len()
        {
            return Err(CodecError::Invalid("hybrid NV12 input").into());
        }
        if self.last_pts.is_some_and(|t| t >= pts) {
            return Err(CodecError::Invalid("hybrid timestamp").into());
        }
        if let Some(last) = self.last_pts {
            let earned = (pts - last).min(2_000_000) * DESKTOP_BYTES_PER_SECOND / 1_000_000;
            self.byte_credit = (self.byte_credit + earned).min(KEY_BURST_BYTES as u64);
        }
        self.last_pts = Some(pts);
        // Sample both planes. This signal only schedules a probe; actual encoded length decides the mode.
        let mut changed = 0;
        for (i, &pixel) in frame.data.iter().step_by(997).enumerate() {
            if let Some(old) = self.sample.get_mut(i) {
                changed += usize::from(old.abs_diff(pixel) > 8);
                *old = pixel;
            } else {
                self.sample.push(pixel);
            }
        }
        self.quiet_frames = if changed * 10 <= self.sample.len() {
            self.quiet_frames.saturating_add(1)
        } else {
            0
        };
        let since = self.last_rejected.map_or(u64::MAX, |t| pts - t);
        if self.active == Mode::Desktop
            || since >= PROBE_US
            || (self.quiet_frames >= 2 && since >= 250_000)
        {
            let key = force_key || self.active == Mode::H264;
            let unit = self.desktop.encode(&frame.data, pts, key)?;
            let budget = if unit.is_keyframe {
                KEY_BURST_BYTES
            } else {
                DELTA_BUDGET_BYTES
            };
            let cost = (unit.bytes.len() + PREFIX) as u64;
            if unit.bytes.len() <= budget && self.byte_credit >= cost {
                self.active = Mode::Desktop;
                self.byte_credit -= cost;
                return Ok(Some(StreamUnit::new(
                    Mode::Desktop,
                    pts,
                    unit.is_keyframe,
                    &unit.bytes,
                )));
            }
            self.last_rejected = Some(pts);
            if self.active == Mode::Desktop {
                self.video_needs_idr = true;
            }
            self.active = Mode::H264;
        }
        self.video_needs_idr |= force_key;
        if self.video_needs_idr {
            self.video.request_keyframe();
        }
        let mut units = self.video.encode(frame)?;
        if units.len() > 1 {
            return Err(CodecError::Invalid("multiple H.264 units per input").into());
        }
        let Some(unit) = units.pop() else {
            return Ok(None);
        };
        if self.video_needs_idr && !unit.is_keyframe {
            return Ok(None);
        }
        self.video_needs_idr = false;
        Ok(Some(StreamUnit::new(
            Mode::H264,
            unit.timestamp_us,
            unit.is_keyframe,
            &unit.bytes,
        )))
    }
}

pub enum Picture<'a> {
    Desktop(DecodedDesktop<'a>),
    H264(DecodedYUV<'a>),
}
pub struct TimedPicture<'a> {
    pub timestamp_us: u64,
    pub picture: Picture<'a>,
}

pub struct HybridDecoder {
    size: Nv12Size,
    desktop: DesktopDecoder,
    video: Decoder,
    active: Option<Mode>,
    last_pts: Option<u64>,
}

impl HybridDecoder {
    pub fn new(size: Nv12Size) -> Result<Self, HybridError> {
        Ok(Self {
            size,
            desktop: DesktopDecoder::new(size)?,
            video: Decoder::new()?,
            active: None,
            last_pts: None,
        })
    }

    pub fn decode(&mut self, wire: &[u8]) -> Result<Option<TimedPicture<'_>>, HybridError> {
        if wire.len() <= PREFIX
            || wire.len() > PREFIX + self.size.max_packet_len()
            || &wire[..4] != SIGNATURE
        {
            return Err(CodecError::Invalid("hybrid header or length").into());
        }
        let pts = u64::from_le_bytes(wire[5..13].try_into().unwrap());
        if self.last_pts.is_some_and(|t| pts <= t) {
            return Err(CodecError::Invalid("stale hybrid frame").into());
        }
        let data = &wire[PREFIX..];
        let (mode, picture) = match wire[4] {
            0 => {
                if data.len() < HEADER
                    || &data[..4] != MAGIC
                    || read_u16(data, 5) != self.size.width
                    || read_u16(data, 7) != self.size.height
                    || data[17..25] != wire[5..13]
                {
                    return Err(CodecError::Invalid("desktop identity or timestamp").into());
                }
                if self.active != Some(Mode::Desktop) && data[4] != KEY {
                    return Err(CodecError::NeedKeyframe.into());
                }
                (
                    Mode::Desktop,
                    Some(Picture::Desktop(self.desktop.decode(data)?)),
                )
            }
            1 => {
                if self.active != Some(Mode::H264) {
                    if !openh264::nal_units(data).any(|n| {
                        n.strip_prefix(&[0, 0, 1])
                            .and_then(|p| p.first())
                            .is_some_and(|b| b & 31 == 5)
                    }) {
                        return Err(CodecError::NeedKeyframe.into());
                    }
                    self.video = Decoder::new()?;
                }
                let pic = self.video.decode(data)?;
                if let Some(ref image) = pic {
                    use openh264::formats::YUVSource;
                    if image.dimensions() != (self.size.width, self.size.height) {
                        return Err(CodecError::Geometry.into());
                    }
                }
                (Mode::H264, pic.map(Picture::H264))
            }
            _ => return Err(CodecError::Invalid("hybrid codec tag").into()),
        };
        self.active = Some(mode);
        self.last_pts = Some(pts);
        Ok(picture.map(|picture| TimedPicture {
            timestamp_us: pts,
            picture,
        }))
    }

    pub fn flush_video(&mut self) -> Result<Vec<DecodedYUV<'_>>, HybridError> {
        Ok(self.video.flush_remaining()?)
    }
}
