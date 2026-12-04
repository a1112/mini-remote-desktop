use crate::{installed_kernel, Kernel, LoadedBackend};
use anyhow::{ensure, Context, Result};
use mrd_pipeline_core::{
    CapturedFrame, DecodedFrame, EncodedAccessUnit, FramePixelFormat, PipelineError, VideoCodec,
    VideoDecoder, VideoEncoder,
};
use mrd_plugin_api::*;
use std::{
    ffi::c_void,
    ptr::{self, NonNull},
    slice,
    sync::Arc,
};

pub struct CodecInstance {
    handle: NonNull<c_void>,
    backend: Arc<LoadedBackend>,
}
// ABI v1 guarantees ownership may move between threads. All calls require exclusive access.
unsafe impl Send for CodecInstance {}

impl Kernel {
    pub fn create_codec(&self, id: &str, config: &CodecConfig) -> Result<CodecInstance> {
        let required_role = match config.role {
            ENCODE | ENCODE_AGENT_CAPTURE => ENCODE,
            DECODE => DECODE,
            _ => anyhow::bail!("unknown codec role"),
        };
        let backend = self.load(id)?;
        ensure!(
            backend.api.roles & required_role != 0,
            "backend does not implement the requested role"
        );
        let mut handle = ptr::null_mut();
        let result = unsafe { backend.api.create.unwrap()(config, &mut handle) };
        ensure!(result == OK, "create codec failed ({result})");
        Ok(CodecInstance {
            handle: NonNull::new(handle).context("backend returned an empty instance")?,
            backend,
        })
    }
}
impl CodecInstance {
    /// # Safety
    /// Input data and the callback context must live until the synchronous call returns.
    pub unsafe fn process(&mut self, packet: &Packet, emit: Emit, user: *mut c_void) -> i32 {
        self.backend.api.process.unwrap()(self.handle.as_ptr(), packet, Some(emit), user)
    }
}
impl Drop for CodecInstance {
    fn drop(&mut self) {
        unsafe {
            self.backend.api.destroy.unwrap()(self.handle.as_ptr());
        }
    }
}

fn error(e: impl std::fmt::Display) -> PipelineError {
    PipelineError::message(e.to_string())
}
#[derive(Clone, Default)]
pub enum BackendSource {
    #[default]
    Installed,
    Embedded(Arc<Kernel>),
}
impl BackendSource {
    pub fn kernel(&self) -> Result<&Kernel, PipelineError> {
        match self {
            Self::Installed => installed_kernel().map_err(error),
            Self::Embedded(kernel) => Ok(kernel),
        }
    }
    pub fn encoder(
        &self,
        width: usize,
        height: usize,
        fps: u32,
        bitrate: u32,
    ) -> Result<BackendEncoder, PipelineError> {
        self.encoder_for_role(ENCODE, width, height, fps, bitrate)
    }
    pub fn agent_capture_encoder(
        &self,
        width: usize,
        height: usize,
        fps: u32,
        bitrate: u32,
    ) -> Result<BackendEncoder, PipelineError> {
        self.encoder_for_role(ENCODE_AGENT_CAPTURE, width, height, fps, bitrate)
    }
    fn encoder_for_role(
        &self,
        role: u32,
        width: usize,
        height: usize,
        fps: u32,
        bitrate: u32,
    ) -> Result<BackendEncoder, PipelineError> {
        let config = CodecConfig {
            role,
            width: width.try_into().map_err(error)?,
            height: height.try_into().map_err(error)?,
            fps,
            bitrate,
        };
        Ok(BackendEncoder {
            codec: self
                .kernel()?
                .create_codec("openh264", &config)
                .map_err(error)?,
            force_keyframe: false,
        })
    }
    pub fn decoder(&self) -> Result<BackendDecoder, PipelineError> {
        let config = CodecConfig {
            role: DECODE,
            width: 0,
            height: 0,
            fps: 0,
            bitrate: 0,
        };
        Ok(BackendDecoder {
            codec: self
                .kernel()?
                .create_codec("openh264", &config)
                .map_err(error)?,
            frames: Vec::new(),
        })
    }
}

pub struct BackendEncoder {
    codec: CodecInstance,
    force_keyframe: bool,
}
impl BackendEncoder {
    pub fn new(width: usize, height: usize, fps: u32) -> Result<Self, PipelineError> {
        Self::new_with_bitrate(width, height, fps, 0)
    }
    pub fn new_with_bitrate(
        width: usize,
        height: usize,
        fps: u32,
        bitrate: u32,
    ) -> Result<Self, PipelineError> {
        BackendSource::Installed.encoder(width, height, fps, bitrate)
    }
}
unsafe extern "C" fn receive_unit(user: *mut c_void, packet: *const Packet) -> i32 {
    let Some(p) = packet.as_ref() else {
        return INVALID;
    };
    if p.format != H264 || p.data.is_null() || p.len == 0 || p.len > 64 * 1024 * 1024 {
        return INVALID;
    }
    let units = &mut *user.cast::<Vec<EncodedAccessUnit>>();
    units.push(EncodedAccessUnit {
        codec: VideoCodec::H264,
        timestamp_us: p.timestamp_us,
        is_keyframe: p.keyframe != 0,
        bytes: slice::from_raw_parts(p.data, p.len).to_vec(),
    });
    OK
}
impl VideoEncoder for BackendEncoder {
    fn request_keyframe(&mut self) {
        self.force_keyframe = true;
    }
    fn encode(&mut self, frame: &CapturedFrame) -> Result<Vec<EncodedAccessUnit>, PipelineError> {
        let format = match frame.pixel_format {
            FramePixelFormat::Bgra32 => BGRA,
            FramePixelFormat::Rgba32 => RGBA,
            FramePixelFormat::Rgb24 => RGB,
            FramePixelFormat::Nv12 => NV12,
        };
        let packet = Packet {
            format,
            width: frame.width.try_into().map_err(error)?,
            height: frame.height.try_into().map_err(error)?,
            row_pitch: 0,
            uv_pitch: 0,
            keyframe: self.force_keyframe.into(),
            timestamp_us: frame.timestamp_us,
            data: frame.data.as_ptr(),
            len: frame.data.len(),
        };
        let mut units = Vec::new();
        let status = unsafe {
            self.codec
                .process(&packet, receive_unit, ptr::from_mut(&mut units).cast())
        };
        if status != OK {
            return Err(error(format!("encode.openh264 failed ({status})")));
        }
        self.force_keyframe = false;
        Ok(units)
    }
}
pub struct BackendDecoder {
    codec: CodecInstance,
    frames: Vec<DecodedFrame>,
}
impl BackendDecoder {
    pub fn new() -> Result<Self, PipelineError> {
        BackendSource::Installed.decoder()
    }
}
unsafe extern "C" fn receive_frame(user: *mut c_void, packet: *const Packet) -> i32 {
    let Some(p) = packet.as_ref() else {
        return INVALID;
    };
    let (w, h, y, uv) = (
        p.width as usize,
        p.height as usize,
        p.row_pitch as usize,
        p.uv_pitch as usize,
    );
    let len = y.checked_mul(h).and_then(|n| {
        uv.checked_mul(h.div_ceil(2))?
            .checked_mul(2)?
            .checked_add(n)
    });
    if p.format != I420
        || p.data.is_null()
        || w == 0
        || h == 0
        || y < w
        || uv < w.div_ceil(2)
        || len != Some(p.len)
        || p.len > 256 * 1024 * 1024
    {
        return INVALID;
    }
    let frames = &mut *user.cast::<Vec<DecodedFrame>>();
    frames.push(DecodedFrame::from_cpu_i420(
        w,
        h,
        p.timestamp_us,
        y,
        uv,
        slice::from_raw_parts(p.data, p.len).to_vec(),
    ));
    OK
}
impl VideoDecoder for BackendDecoder {
    fn push_access_unit(&mut self, data: &[u8]) -> Result<(), PipelineError> {
        let packet = Packet {
            format: H264,
            width: 0,
            height: 0,
            row_pitch: 0,
            uv_pitch: 0,
            keyframe: 0,
            timestamp_us: 0,
            data: data.as_ptr(),
            len: data.len(),
        };
        let status = unsafe {
            self.codec.process(
                &packet,
                receive_frame,
                ptr::from_mut(&mut self.frames).cast(),
            )
        };
        if status != OK {
            return Err(error(format!("decode.h264_software failed ({status})")));
        }
        Ok(())
    }
    fn drain_decoded_frames(&mut self) -> Vec<DecodedFrame> {
        std::mem::take(&mut self.frames)
    }
}
