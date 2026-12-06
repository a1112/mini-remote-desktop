//! Experimental ordered stream. A sender may move between a lossless desktop
//! reference and low-delay H.264 only at an independently decodable frame.
use super::{
    read_u16, CodecError, DecodedDesktop, DesktopDecoder, DesktopEncoder, Nv12Size, HEADER, KEY,
    MAGIC,
};
#[cfg(all(target_os = "macos", feature = "videotoolbox"))]
use mrd_codec_videotoolbox::{RealtimeH264Decoder, RealtimeH264Encoder};
use mrd_encode_openh264::OpenH264Encoder;
use mrd_pipeline_core::{CapturedFrame, FramePixelFormat, PipelineError, VideoEncoder};
use openh264::decoder::{DecodedYUV, Decoder};
use thiserror::Error;

const SIGNATURE: &[u8; 4] = b"MDH1";
#[cfg(all(target_os = "macos", feature = "videotoolbox"))]
const HIGH_PROFILE_SIGNATURE: &[u8; 4] = b"MDH2";
#[cfg(all(target_os = "macos", feature = "videotoolbox"))]
mod scale;
#[cfg(all(target_os = "macos", feature = "videotoolbox"))]
const HALF_HIGH_SIGNATURE: &[u8; 4] = b"MDH3";

#[cfg(all(target_os = "macos", feature = "videotoolbox"))]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum VideoResolution {
    Full,
    Half,
}

#[cfg(all(target_os = "macos", feature = "videotoolbox"))]
impl VideoResolution {
    fn format(self, source: Nv12Size) -> Result<(Nv12Size, &'static [u8; 4]), CodecError> {
        match self {
            Self::Full => Ok((source, HIGH_PROFILE_SIGNATURE)),
            Self::Half if source.width.is_multiple_of(4) && source.height.is_multiple_of(4) => {
                Ok((
                    Nv12Size::new(source.width / 2, source.height / 2)?,
                    HALF_HIGH_SIGNATURE,
                ))
            }
            Self::Half => Err(CodecError::Geometry),
        }
    }
}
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
    fn new(signature: &[u8; 4], mode: Mode, pts: u64, key: bool, data: &[u8]) -> Self {
        let mut bytes = Vec::with_capacity(PREFIX + data.len());
        bytes.extend_from_slice(signature);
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
    video: Box<dyn VideoEncoder + Send>,
    hardware_evidence: Option<&'static str>,
    #[cfg(all(target_os = "macos", feature = "videotoolbox"))]
    half_frame: Option<CapturedFrame>,
    signature: &'static [u8; 4],
    active: Mode,
    video_needs_idr: bool,
    last_rejected: Option<u64>,
    last_pts: Option<u64>,
    sample: Vec<u8>,
    quiet_frames: u32,
    byte_credit: u64,
}

impl HybridEncoder {
    pub(crate) fn probe_desktop_on_next_input(&mut self) {
        self.last_rejected = None;
    }
    pub(crate) fn supports_viewport(&self, size: Nv12Size) -> bool {
        self.size == size && self.signature != b"MDH3"
    }
    pub fn new(size: Nv12Size, fps: u32, video_bps: u32) -> Result<Self, HybridError> {
        let video = OpenH264Encoder::new_for_desktop(size.width, size.height, fps, video_bps)?;
        Self::with_encoder(size, Box::new(video), SIGNATURE, None)
    }

    /// Desktop updates retain the source geometry. Both peers select the H.264 geometry.
    #[cfg(all(target_os = "macos", feature = "videotoolbox"))]
    pub fn new_videotoolbox(
        size: Nv12Size,
        fps: u32,
        video_bps: u32,
        resolution: VideoResolution,
    ) -> Result<Self, HybridError> {
        let (video_size, signature) = resolution.format(size)?;
        let video = RealtimeH264Encoder::new(video_size.width, video_size.height, fps, video_bps)?;
        let proof = video.hardware_evidence();
        let mut encoder = Self::with_encoder(size, Box::new(video), signature, Some(proof))?;
        if resolution == VideoResolution::Half {
            encoder.half_frame = Some(CapturedFrame::from_cpu(
                video_size.width,
                video_size.height,
                FramePixelFormat::Nv12,
                0,
                vec![0; video_size.frame_len()],
            ));
        }
        Ok(encoder)
    }

    #[cfg(all(target_os = "macos", feature = "videotoolbox"))]
    pub fn video_format(&self) -> (&'static str, (usize, usize)) {
        let dimensions = self
            .half_frame
            .as_ref()
            .map_or((self.size.width, self.size.height), |f| (f.width, f.height));
        (
            std::str::from_utf8(self.signature).expect("ASCII format identifier"),
            dimensions,
        )
    }

    pub fn hardware_evidence(&self) -> Option<&'static str> {
        self.hardware_evidence
    }

    pub fn set_link_capacity(&mut self, kbps: u32, fps: u32) -> Result<(), CodecError> {
        self.desktop.set_link_capacity(kbps, fps)
    }

    pub fn key_compression_stats(&self) -> Option<(u64, u64)> {
        self.desktop.key_compression_stats()
    }

    fn with_encoder(
        size: Nv12Size,
        video: Box<dyn VideoEncoder + Send>,
        signature: &'static [u8; 4],
        hardware_evidence: Option<&'static str>,
    ) -> Result<Self, HybridError> {
        Ok(Self {
            size,
            desktop: DesktopEncoder::new(size)?,
            video,
            signature,
            hardware_evidence,
            #[cfg(all(target_os = "macos", feature = "videotoolbox"))]
            half_frame: None,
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
                    self.signature,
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
        #[cfg(all(target_os = "macos", feature = "videotoolbox"))]
        let frame = if let Some(half) = self.half_frame.as_mut() {
            scale::downsample(frame, half);
            &*half
        } else {
            frame
        };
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
            self.signature,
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
    #[cfg(all(target_os = "macos", feature = "videotoolbox"))]
    VideoToolbox(mrd_pipeline_core::DecodedFrame),
}
pub struct TimedPicture<'a> {
    pub timestamp_us: u64,
    pub picture: Picture<'a>,
}

enum VideoReceive {
    OpenH264(Box<Decoder>),
    #[cfg(all(target_os = "macos", feature = "videotoolbox"))]
    VideoToolbox(RealtimeH264Decoder),
}

pub struct HybridDecoder {
    size: Nv12Size,
    desktop: DesktopDecoder,
    video: VideoReceive,
    signature: &'static [u8; 4],
    active: Option<Mode>,
    last_pts: Option<u64>,
}

impl HybridDecoder {
    pub(crate) fn supports_viewport(&self, size: Nv12Size) -> bool {
        self.size == size && self.signature != b"MDH3"
    }
    pub fn new(size: Nv12Size) -> Result<Self, HybridError> {
        Self::with_decoder(
            size,
            VideoReceive::OpenH264(Box::new(Decoder::new()?)),
            SIGNATURE,
        )
    }

    #[cfg(all(target_os = "macos", feature = "videotoolbox"))]
    pub fn new_videotoolbox(
        size: Nv12Size,
        resolution: VideoResolution,
    ) -> Result<Self, HybridError> {
        let (video_size, signature) = resolution.format(size)?;
        Self::with_decoder(
            size,
            VideoReceive::VideoToolbox(RealtimeH264Decoder::new(
                video_size.width,
                video_size.height,
            )?),
            signature,
        )
    }

    #[cfg(all(target_os = "macos", feature = "videotoolbox"))]
    pub fn hardware_decoder_active(&self) -> bool {
        matches!(&self.video, VideoReceive::VideoToolbox(dec) if dec.hardware_session_active())
    }

    fn with_decoder(
        size: Nv12Size,
        video: VideoReceive,
        signature: &'static [u8; 4],
    ) -> Result<Self, HybridError> {
        Ok(Self {
            size,
            desktop: DesktopDecoder::new(size)?,
            video,
            signature,
            active: None,
            last_pts: None,
        })
    }

    pub fn decode(&mut self, wire: &[u8]) -> Result<Option<TimedPicture<'_>>, HybridError> {
        if wire.len() <= PREFIX
            || wire.len() > PREFIX + self.size.max_packet_len()
            || &wire[..4] != self.signature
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
                let entering = self.active != Some(Mode::H264);
                let pic = match &mut self.video {
                    VideoReceive::OpenH264(dec) => {
                        if entering {
                            if !openh264::nal_units(data).any(|n| {
                                n.strip_prefix(&[0, 0, 1])
                                    .and_then(|p| p.first())
                                    .is_some_and(|b| b & 31 == 5)
                            }) {
                                return Err(CodecError::NeedKeyframe.into());
                            }
                            **dec = Decoder::new()?;
                        }
                        let pic = dec.decode(data)?;
                        if let Some(ref image) = pic {
                            use openh264::formats::YUVSource;
                            if image.dimensions() != (self.size.width, self.size.height) {
                                return Err(CodecError::Geometry.into());
                            }
                        }
                        pic.map(Picture::H264)
                    }
                    #[cfg(all(target_os = "macos", feature = "videotoolbox"))]
                    VideoReceive::VideoToolbox(dec) => {
                        let picture = dec.decode_frame(data, pts, entering)?;
                        Some(Picture::VideoToolbox(
                            if self.signature == HALF_HIGH_SIGNATURE {
                                scale::expand(picture, self.size)?
                            } else {
                                picture
                            },
                        ))
                    }
                };
                (Mode::H264, pic)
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

    pub(crate) fn require_independent(&mut self) {
        self.active = None;
    }

    pub fn flush_video(&mut self) -> Result<Vec<DecodedYUV<'_>>, HybridError> {
        match &mut self.video {
            VideoReceive::OpenH264(dec) => Ok(dec.flush_remaining()?),
            // Every successful native submission returned its own timed callback.
            #[cfg(all(target_os = "macos", feature = "videotoolbox"))]
            VideoReceive::VideoToolbox(_) => Ok(Vec::new()),
        }
    }
}
