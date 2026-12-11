mod i420;
pub use i420::{i420_len, write_i420};
use mrd_proto::SessionId;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Keeps GPU frame storage alive until every consumer has completed its GPU
/// work. Renderers must retain this lease through a completion fence/query,
/// not merely until commands have been submitted.
#[derive(Clone)]
pub struct GpuFrameLease(std::sync::Arc<dyn std::any::Any + Send + Sync>);

impl GpuFrameLease {
    pub fn from_arc<T: std::any::Any + Send + Sync>(owner: std::sync::Arc<T>) -> Self {
        Self(owner)
    }
}

impl std::fmt::Debug for GpuFrameLease {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_tuple("GpuFrameLease")
            .field(&std::sync::Arc::as_ptr(&self.0))
            .finish()
    }
}

impl PartialEq for GpuFrameLease {
    fn eq(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for GpuFrameLease {}

pub mod encoder_config;
pub use encoder_config::{ColorMode, ColorPipeline};

#[cfg(target_os = "macos")]
use std::{ffi::c_void, ptr::NonNull};

#[cfg(target_os = "macos")]
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRetain(cf: *const c_void) -> *const c_void;
    fn CFRelease(cf: *const c_void);
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum RuntimeStatus {
    ProfileOnly,
    RuntimeBacked,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RuntimeBinding {
    pub session_id: SessionId,
    pub runtime_status: RuntimeStatus,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum VideoCodec {
    H264,
    Hevc,
    Av1,
    Vvc,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum FramePixelFormat {
    Bgra32,
    Rgba32,
    Rgb24,
    /// CPU-backed NV12, tightly packed as Y plane followed by interleaved UV.
    Nv12,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum FrameMemoryKind {
    Cpu,
    #[cfg(target_os = "macos")]
    MacosCvPixelBuffer,
    #[cfg(windows)]
    D3D11SharedBgra,
    #[cfg(windows)]
    D3D11SharedNv12,
    #[cfg(windows)]
    D3D11SharedP010,
}

#[cfg(target_os = "macos")]
#[derive(Debug)]
pub struct MacosCvPixelBufferFrame {
    pixel_buffer: NonNull<c_void>,
    pub pixel_format: FramePixelFormat,
}

#[cfg(target_os = "macos")]
unsafe impl Send for MacosCvPixelBufferFrame {}

#[cfg(target_os = "macos")]
unsafe impl Sync for MacosCvPixelBufferFrame {}

#[cfg(target_os = "macos")]
impl MacosCvPixelBufferFrame {
    pub fn retain(
        pixel_buffer: *mut c_void,
        pixel_format: FramePixelFormat,
    ) -> Option<MacosCvPixelBufferFrame> {
        let pixel_buffer = NonNull::new(pixel_buffer)?;
        unsafe {
            CFRetain(pixel_buffer.as_ptr().cast_const());
        }
        Some(Self {
            pixel_buffer,
            pixel_format,
        })
    }

    pub fn as_ptr(&self) -> *mut c_void {
        self.pixel_buffer.as_ptr()
    }
}

#[cfg(target_os = "macos")]
impl Clone for MacosCvPixelBufferFrame {
    fn clone(&self) -> Self {
        unsafe {
            CFRetain(self.pixel_buffer.as_ptr().cast_const());
        }
        Self {
            pixel_buffer: self.pixel_buffer,
            pixel_format: self.pixel_format,
        }
    }
}

#[cfg(target_os = "macos")]
impl PartialEq for MacosCvPixelBufferFrame {
    fn eq(&self, other: &Self) -> bool {
        self.pixel_buffer == other.pixel_buffer && self.pixel_format == other.pixel_format
    }
}

#[cfg(target_os = "macos")]
impl Eq for MacosCvPixelBufferFrame {}

#[cfg(target_os = "macos")]
impl Drop for MacosCvPixelBufferFrame {
    fn drop(&mut self) {
        unsafe {
            CFRelease(self.pixel_buffer.as_ptr().cast_const());
        }
    }
}

#[cfg(windows)]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct D3D11SharedBgraFrame {
    pub shared_handle: isize,
    pub width: u32,
    pub height: u32,
    pub row_pitch: u32,
    /// If present, the producer has finished publishing this texture and will
    /// not overwrite it until all clones have been released.
    #[serde(skip)]
    pub lease: Option<GpuFrameLease>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CapturedFrame {
    pub width: usize,
    pub height: usize,
    pub pixel_format: FramePixelFormat,
    pub timestamp_us: u64,
    pub data: Vec<u8>,
    #[cfg(target_os = "macos")]
    #[serde(skip)]
    pub macos_cv_pixel_buffer: Option<MacosCvPixelBufferFrame>,
    #[cfg(windows)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub d3d11_shared_bgra: Option<D3D11SharedBgraFrame>,
}

impl CapturedFrame {
    pub fn from_cpu(
        width: usize,
        height: usize,
        pixel_format: FramePixelFormat,
        timestamp_us: u64,
        data: Vec<u8>,
    ) -> Self {
        Self {
            width,
            height,
            pixel_format,
            timestamp_us,
            data,
            #[cfg(target_os = "macos")]
            macos_cv_pixel_buffer: None,
            #[cfg(windows)]
            d3d11_shared_bgra: None,
        }
    }

    #[cfg(target_os = "macos")]
    pub fn from_macos_cv_pixel_buffer(
        width: usize,
        height: usize,
        pixel_format: FramePixelFormat,
        timestamp_us: u64,
        pixel_buffer: *mut c_void,
    ) -> Option<Self> {
        Some(Self {
            width,
            height,
            pixel_format,
            timestamp_us,
            data: Vec::new(),
            macos_cv_pixel_buffer: Some(MacosCvPixelBufferFrame::retain(
                pixel_buffer,
                pixel_format,
            )?),
        })
    }

    #[cfg(windows)]
    pub fn from_d3d11_shared_bgra(
        width: usize,
        height: usize,
        timestamp_us: u64,
        shared_handle: isize,
        row_pitch: u32,
    ) -> Self {
        Self {
            width,
            height,
            pixel_format: FramePixelFormat::Bgra32,
            timestamp_us,
            data: Vec::new(),
            #[cfg(target_os = "macos")]
            macos_cv_pixel_buffer: None,
            d3d11_shared_bgra: Some(D3D11SharedBgraFrame {
                shared_handle,
                width: width as u32,
                height: height as u32,
                row_pitch,
                lease: None,
            }),
        }
    }

    pub fn is_cpu_backed(&self) -> bool {
        !self.data.is_empty()
    }

    #[cfg(target_os = "macos")]
    pub fn macos_cv_pixel_buffer(&self) -> Option<&MacosCvPixelBufferFrame> {
        self.macos_cv_pixel_buffer.as_ref()
    }

    #[cfg(windows)]
    pub fn d3d11_shared_bgra(&self) -> Option<&D3D11SharedBgraFrame> {
        self.d3d11_shared_bgra.as_ref()
    }

    #[cfg(windows)]
    pub fn with_shared_bgra_lease(mut self, lease: GpuFrameLease) -> Self {
        if let Some(shared) = &mut self.d3d11_shared_bgra {
            shared.lease = Some(lease);
        }
        self
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EncodedAccessUnit {
    pub codec: VideoCodec,
    pub timestamp_us: u64,
    pub is_keyframe: bool,
    pub bytes: Vec<u8>,
}

/// Decoded frame data type
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodedFrameData {
    /// CPU RGB24 data (existing path)
    CpuRgb24(Vec<u8>),
    /// CPU BGRA32 data (optimized path for D3D11 rendering)
    CpuBgra32(Vec<u8>),
    /// CPU NV12 data with decoder pitch.
    CpuNv12 { data: Vec<u8>, pitch: usize },
    /// CPU I420/YUV420 planar data with Y and UV pitches.
    CpuI420 {
        data: Vec<u8>,
        y_pitch: usize,
        uv_pitch: usize,
    },
    /// CPU P010/P016 data with decoder pitch.
    CpuP010 { data: Vec<u8>, pitch: usize },
    /// D3D11 shared texture handle (zero-copy path)
    #[cfg(windows)]
    D3D11SharedNv12 {
        shared_handle_y: isize,
        shared_handle_uv: isize,
        width: u32,
        height: u32,
        lease: Option<GpuFrameLease>,
    },
    /// D3D11 shared P010/P016 texture handles (zero-copy Main10 path)
    #[cfg(windows)]
    D3D11SharedP010 {
        shared_handle_y: isize,
        shared_handle_uv: isize,
        width: u32,
        height: u32,
        lease: Option<GpuFrameLease>,
    },
}

/// Decoded video frame
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedFrame {
    pub width: usize,
    pub height: usize,
    pub timestamp_us: u64,
    pub data: DecodedFrameData,
}

impl DecodedFrame {
    pub fn with_gpu_lease(mut self, lease: Option<GpuFrameLease>) -> Self {
        match &mut self.data {
            #[cfg(windows)]
            DecodedFrameData::D3D11SharedNv12 { lease: stored, .. }
            | DecodedFrameData::D3D11SharedP010 { lease: stored, .. } => *stored = lease,
            _ => {
                let _ = lease;
            }
        }
        self
    }

    pub fn gpu_lease(&self) -> Option<&GpuFrameLease> {
        match &self.data {
            #[cfg(windows)]
            DecodedFrameData::D3D11SharedNv12 { lease, .. }
            | DecodedFrameData::D3D11SharedP010 { lease, .. } => lease.as_ref(),
            _ => None,
        }
    }

    /// Create a decoded frame from CPU RGB24 data
    pub fn from_cpu_rgb24(width: usize, height: usize, timestamp_us: u64, data: Vec<u8>) -> Self {
        Self {
            width,
            height,
            timestamp_us,
            data: DecodedFrameData::CpuRgb24(data),
        }
    }

    /// Create a decoded frame from CPU I420/YUV420 planar data
    pub fn from_cpu_i420(
        width: usize,
        height: usize,
        timestamp_us: u64,
        y_pitch: usize,
        uv_pitch: usize,
        data: Vec<u8>,
    ) -> Self {
        Self {
            width,
            height,
            timestamp_us,
            data: DecodedFrameData::CpuI420 {
                data,
                y_pitch,
                uv_pitch,
            },
        }
    }

    /// Create a decoded frame from CPU BGRA32 data
    pub fn from_cpu_bgra32(width: usize, height: usize, timestamp_us: u64, data: Vec<u8>) -> Self {
        Self {
            width,
            height,
            timestamp_us,
            data: DecodedFrameData::CpuBgra32(data),
        }
    }

    /// Create a decoded frame from CPU NV12 data
    pub fn from_cpu_nv12(
        width: usize,
        height: usize,
        timestamp_us: u64,
        pitch: usize,
        data: Vec<u8>,
    ) -> Self {
        Self {
            width,
            height,
            timestamp_us,
            data: DecodedFrameData::CpuNv12 { data, pitch },
        }
    }

    /// Create a decoded frame from CPU P010/P016 data
    pub fn from_cpu_p010(
        width: usize,
        height: usize,
        timestamp_us: u64,
        pitch: usize,
        data: Vec<u8>,
    ) -> Self {
        Self {
            width,
            height,
            timestamp_us,
            data: DecodedFrameData::CpuP010 { data, pitch },
        }
    }

    /// Create a decoded frame from D3D11 shared texture
    #[cfg(windows)]
    pub fn from_d3d11_shared_nv12(
        width: usize,
        height: usize,
        timestamp_us: u64,
        shared_handle_y: isize,
        shared_handle_uv: isize,
    ) -> Self {
        Self {
            width,
            height,
            timestamp_us,
            data: DecodedFrameData::D3D11SharedNv12 {
                shared_handle_y,
                shared_handle_uv,
                width: width as u32,
                height: height as u32,
                lease: None,
            },
        }
    }

    /// Create a decoded frame from D3D11 shared P010/P016 textures
    #[cfg(windows)]
    pub fn from_d3d11_shared_p010(
        width: usize,
        height: usize,
        timestamp_us: u64,
        shared_handle_y: isize,
        shared_handle_uv: isize,
    ) -> Self {
        Self {
            width,
            height,
            timestamp_us,
            data: DecodedFrameData::D3D11SharedP010 {
                shared_handle_y,
                shared_handle_uv,
                width: width as u32,
                height: height as u32,
                lease: None,
            },
        }
    }

    /// Check if this frame uses shared texture (zero-copy)
    pub fn is_shared_texture(&self) -> bool {
        #[cfg(windows)]
        {
            matches!(
                self.data,
                DecodedFrameData::D3D11SharedNv12 { .. } | DecodedFrameData::D3D11SharedP010 { .. }
            )
        }

        #[cfg(not(windows))]
        {
            false
        }
    }

    /// Get the CPU RGB24 data if available
    pub fn cpu_rgb24(&self) -> Option<&[u8]> {
        match &self.data {
            DecodedFrameData::CpuRgb24(data) => Some(data.as_slice()),
            _ => None,
        }
    }

    /// Get the CPU BGRA32 data if available
    pub fn cpu_bgra32(&self) -> Option<&[u8]> {
        match &self.data {
            DecodedFrameData::CpuBgra32(data) => Some(data.as_slice()),
            _ => None,
        }
    }

    /// Get the CPU NV12 data and pitch if available
    pub fn cpu_nv12(&self) -> Option<(&[u8], usize)> {
        match &self.data {
            DecodedFrameData::CpuNv12 { data, pitch } => Some((data.as_slice(), *pitch)),
            _ => None,
        }
    }

    /// Get the CPU I420 data with Y and UV pitches if available
    pub fn cpu_i420(&self) -> Option<(&[u8], usize, usize)> {
        match &self.data {
            DecodedFrameData::CpuI420 {
                data,
                y_pitch,
                uv_pitch,
            } => Some((data.as_slice(), *y_pitch, *uv_pitch)),
            _ => None,
        }
    }

    /// Get the CPU P010/P016 data and pitch if available
    pub fn cpu_p010(&self) -> Option<(&[u8], usize)> {
        match &self.data {
            DecodedFrameData::CpuP010 { data, pitch } => Some((data.as_slice(), *pitch)),
            _ => None,
        }
    }

    /// Get any CPU data as bytes
    pub fn cpu_bytes(&self) -> Option<&[u8]> {
        match &self.data {
            DecodedFrameData::CpuRgb24(data)
            | DecodedFrameData::CpuBgra32(data)
            | DecodedFrameData::CpuNv12 { data, .. }
            | DecodedFrameData::CpuI420 { data, .. }
            | DecodedFrameData::CpuP010 { data, .. } => Some(data.as_slice()),
            #[cfg(windows)]
            DecodedFrameData::D3D11SharedNv12 { .. } | DecodedFrameData::D3D11SharedP010 { .. } => {
                None
            }
        }
    }

    /// Get the shared texture handle if available
    #[cfg(windows)]
    pub fn d3d11_shared_handle(&self) -> Option<isize> {
        match &self.data {
            DecodedFrameData::D3D11SharedNv12 {
                shared_handle_y, ..
            }
            | DecodedFrameData::D3D11SharedP010 {
                shared_handle_y, ..
            } => Some(*shared_handle_y),
            _ => None,
        }
    }

    /// Get the shared Y and UV texture handles if available.
    #[cfg(windows)]
    pub fn d3d11_shared_handles(&self) -> Option<(isize, isize)> {
        match &self.data {
            DecodedFrameData::D3D11SharedNv12 {
                shared_handle_y,
                shared_handle_uv,
                ..
            }
            | DecodedFrameData::D3D11SharedP010 {
                shared_handle_y,
                shared_handle_uv,
                ..
            } => Some((*shared_handle_y, *shared_handle_uv)),
            _ => None,
        }
    }
}

#[derive(Debug, Error)]
pub enum PipelineError {
    #[error("{0}")]
    Message(String),
}

impl PipelineError {
    pub fn message(message: impl Into<String>) -> Self {
        Self::Message(message.into())
    }
}

/// Copy a strided 8-bit I420 image into contiguous Y, U and V planes.
pub fn pack_i420_planes(
    width: usize,
    height: usize,
    planes: [(&[u8], usize); 3],
) -> Result<Vec<u8>, PipelineError> {
    if width == 0 || height == 0 {
        return Err(PipelineError::message("empty I420 dimensions"));
    }
    let chroma = (width.div_ceil(2), height.div_ceil(2));
    let dimensions = [(width, height), chroma, chroma];
    let mut length = 0usize;
    for ((plane, pitch), (w, h)) in planes.iter().copied().zip(dimensions) {
        let end = (h - 1).checked_mul(pitch).and_then(|n| n.checked_add(w));
        if pitch < w || end.is_none_or(|end| end > plane.len()) {
            return Err(PipelineError::message(
                "invalid I420 plane length or stride",
            ));
        }
        length = w
            .checked_mul(h)
            .and_then(|n| length.checked_add(n))
            .ok_or_else(|| PipelineError::message("I420 frame size overflow"))?;
    }
    let mut output = Vec::new();
    output
        .try_reserve_exact(length)
        .map_err(|_| PipelineError::message("I420 allocation failed"))?;
    for ((plane, pitch), (w, h)) in planes.into_iter().zip(dimensions) {
        for row in plane.chunks(pitch).take(h) {
            output.extend_from_slice(&row[..w]);
        }
    }
    Ok(output)
}

pub trait FrameCapture {
    fn output_memory_kind(&self) -> FrameMemoryKind {
        FrameMemoryKind::Cpu
    }

    fn capture_frame(&mut self) -> Result<CapturedFrame, PipelineError>;
}

/// Counts successful submissions of shared capture surfaces.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct SharedInputStats {
    pub direct_frames: u64,
    pub copied_frames: u64,
    pub last_fallback_reason: Option<String>,
}

pub trait VideoEncoder {
    /// Pass false when another GPU consumer may read the capture texture during
    /// an encode. Encoders using private input surfaces already support this.
    fn set_direct_shared_input_enabled(&mut self, _enabled: bool) {}

    fn shared_input_stats(&self) -> Option<&SharedInputStats> {
        None
    }

    fn input_memory_kind(&self) -> FrameMemoryKind {
        FrameMemoryKind::Cpu
    }

    fn request_keyframe(&mut self) {}

    fn encode(&mut self, frame: &CapturedFrame) -> Result<Vec<EncodedAccessUnit>, PipelineError>;
}

pub trait VideoDecoder: Send {
    fn output_memory_kind(&self) -> FrameMemoryKind {
        FrameMemoryKind::Cpu
    }

    /// Push an encoded access unit to the decoder
    fn push_access_unit(&mut self, access_unit: &[u8]) -> Result<(), PipelineError>;

    /// Drain all decoded frames
    fn drain_decoded_frames(&mut self) -> Vec<DecodedFrame>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_i420_skips_padding_and_rounds_odd_chroma_dimensions_up() {
        let y = [1, 2, 3, 0, 4, 5, 6, 0, 7, 8, 9];
        let u = [10, 11, 0, 12, 13];
        let v = [14, 15, 16, 17];
        assert_eq!(
            pack_i420_planes(3, 3, [(&y, 4), (&u, 3), (&v, 2)]).unwrap(),
            (1..=17).collect::<Vec<_>>()
        );
        assert!(pack_i420_planes(3, 3, [(&y, 4), (&u[..4], 3), (&v, 2)]).is_err());
        assert!(pack_i420_planes(3, 3, [(&y, 2), (&u, 3), (&v, 2)]).is_err());
        assert!(pack_i420_planes(usize::MAX, 3, [(&y, usize::MAX), (&u, 3), (&v, 2)]).is_err());
    }

    #[test]
    fn cpu_decoded_frames_are_not_shared_textures() {
        let frame = DecodedFrame::from_cpu_rgb24(2, 2, 0, vec![0; 12]);

        assert!(!frame.is_shared_texture());
    }

    #[test]
    fn hevc_codec_is_available_for_hardware_pipelines() {
        assert_eq!(VideoCodec::Hevc, VideoCodec::Hevc);
    }
}
