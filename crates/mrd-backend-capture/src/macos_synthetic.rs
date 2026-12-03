use anyhow::Result;
use mrd_pipeline_core::{
    CapturedFrame, FrameCapture, FrameMemoryKind, FramePixelFormat, PipelineError,
};
use std::time::{SystemTime, UNIX_EPOCH};

pub(super) fn open(width: usize, height: usize) -> Result<Box<dyn FrameCapture + Send>> {
    anyhow::ensure!(
        width >= 2 && height >= 2 && width % 2 == 0 && height % 2 == 0,
        "NV12 synthetic capture dimensions must be positive and even"
    );
    Ok(Box::new(MacosSyntheticCvPixelBufferCapture::new(
        width, height,
    )?))
}

impl FrameCapture for MacosSyntheticCvPixelBufferCapture {
    fn output_memory_kind(&self) -> FrameMemoryKind {
        FrameMemoryKind::MacosCvPixelBuffer
    }

    fn capture_frame(&mut self) -> Result<CapturedFrame, PipelineError> {
        self.capture()
            .map_err(|error| PipelineError::message(error.to_string()))
    }
}

#[link(name = "CoreVideo", kind = "framework")]
unsafe extern "C" {
    fn CVPixelBufferCreate(
        allocator: *const std::ffi::c_void,
        width: usize,
        height: usize,
        pixel_format_type: u32,
        pixel_buffer_attributes: *const std::ffi::c_void,
        pixel_buffer_out: *mut *mut std::ffi::c_void,
    ) -> i32;
    fn CVPixelBufferLockBaseAddress(pixel_buffer: *mut std::ffi::c_void, lock_flags: u64) -> i32;
    fn CVPixelBufferUnlockBaseAddress(pixel_buffer: *mut std::ffi::c_void, lock_flags: u64) -> i32;
    fn CVPixelBufferGetBaseAddressOfPlane(
        pixel_buffer: *mut std::ffi::c_void,
        plane_index: usize,
    ) -> *mut std::ffi::c_void;
    fn CVPixelBufferGetBytesPerRowOfPlane(
        pixel_buffer: *mut std::ffi::c_void,
        plane_index: usize,
    ) -> usize;
    fn CVPixelBufferGetHeightOfPlane(
        pixel_buffer: *mut std::ffi::c_void,
        plane_index: usize,
    ) -> usize;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(cf: *const std::ffi::c_void);
}

const MACOS_SYNTHETIC_CV_SUCCESS: i32 = 0;
const MACOS_SYNTHETIC_CV_PIXEL_FORMAT_NV12_VIDEO_RANGE: u32 = u32::from_be_bytes(*b"420v");
const MACOS_SYNTHETIC_CV_BUFFER_POOL_CAPACITY: usize = 16;

struct MacosSyntheticCvPixelBuffer {
    ptr: *mut std::ffi::c_void,
}

unsafe impl Send for MacosSyntheticCvPixelBuffer {}

impl MacosSyntheticCvPixelBuffer {
    fn new_nv12(width: usize, height: usize) -> Result<Self> {
        let mut pixel_buffer = std::ptr::null_mut();
        let status = unsafe {
            CVPixelBufferCreate(
                std::ptr::null(),
                width,
                height,
                MACOS_SYNTHETIC_CV_PIXEL_FORMAT_NV12_VIDEO_RANGE,
                std::ptr::null(),
                &mut pixel_buffer,
            )
        };
        if status != MACOS_SYNTHETIC_CV_SUCCESS || pixel_buffer.is_null() {
            anyhow::bail!("CVPixelBufferCreate(NV12 synthetic capture) failed: status={status}");
        }
        Ok(Self { ptr: pixel_buffer })
    }

    fn as_ptr(&self) -> *mut std::ffi::c_void {
        self.ptr
    }
}

impl Drop for MacosSyntheticCvPixelBuffer {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe {
                CFRelease(self.ptr.cast_const());
            }
            self.ptr = std::ptr::null_mut();
        }
    }
}

struct MacosSyntheticCvPixelBufferCapture {
    width: usize,
    height: usize,
    frame_index: u64,
    buffers: Vec<MacosSyntheticCvPixelBuffer>,
}

impl MacosSyntheticCvPixelBufferCapture {
    fn new(width: usize, height: usize) -> Result<Self> {
        let mut buffers = Vec::with_capacity(MACOS_SYNTHETIC_CV_BUFFER_POOL_CAPACITY);
        for _ in 0..MACOS_SYNTHETIC_CV_BUFFER_POOL_CAPACITY {
            buffers.push(MacosSyntheticCvPixelBuffer::new_nv12(width, height)?);
        }
        Ok(Self {
            width,
            height,
            frame_index: 0,
            buffers,
        })
    }

    fn capture(&mut self) -> Result<CapturedFrame> {
        let buffer_index = (self.frame_index as usize) % self.buffers.len();
        let pixel_buffer = self.buffers[buffer_index].as_ptr();
        self.fill_pixel_buffer(pixel_buffer)?;
        let timestamp_us = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_micros() as u64;
        self.frame_index = self.frame_index.wrapping_add(1);
        CapturedFrame::from_macos_cv_pixel_buffer(
            self.width,
            self.height,
            FramePixelFormat::Nv12,
            timestamp_us,
            pixel_buffer,
        )
        .ok_or_else(|| anyhow::anyhow!("failed to retain synthetic macOS CVPixelBuffer frame"))
    }

    fn fill_pixel_buffer(&self, pixel_buffer: *mut std::ffi::c_void) -> Result<()> {
        let status = unsafe { CVPixelBufferLockBaseAddress(pixel_buffer, 0) };
        if status != MACOS_SYNTHETIC_CV_SUCCESS {
            anyhow::bail!("CVPixelBufferLockBaseAddress(synthetic) failed: status={status}");
        }

        let y_value = 16_u8.saturating_add((self.frame_index % 220) as u8);
        let fill_result = Self::fill_plane(pixel_buffer, 0, y_value)
            .and_then(|_| Self::fill_plane(pixel_buffer, 1, 128));
        let unlock_status = unsafe { CVPixelBufferUnlockBaseAddress(pixel_buffer, 0) };
        if let Err(error) = fill_result {
            return Err(error);
        }
        if unlock_status != MACOS_SYNTHETIC_CV_SUCCESS {
            anyhow::bail!(
                "CVPixelBufferUnlockBaseAddress(synthetic) failed: status={unlock_status}"
            );
        }
        Ok(())
    }

    fn fill_plane(
        pixel_buffer: *mut std::ffi::c_void,
        plane_index: usize,
        value: u8,
    ) -> Result<()> {
        let base = unsafe { CVPixelBufferGetBaseAddressOfPlane(pixel_buffer, plane_index) };
        if base.is_null() {
            anyhow::bail!("synthetic CVPixelBuffer plane {plane_index} base address is null");
        }
        let stride = unsafe { CVPixelBufferGetBytesPerRowOfPlane(pixel_buffer, plane_index) };
        let rows = unsafe { CVPixelBufferGetHeightOfPlane(pixel_buffer, plane_index) };
        let len = stride
            .checked_mul(rows)
            .ok_or_else(|| anyhow::anyhow!("synthetic CVPixelBuffer plane size overflow"))?;
        let plane = unsafe { std::slice::from_raw_parts_mut(base.cast::<u8>(), len) };
        plane.fill(value);
        Ok(())
    }
}
