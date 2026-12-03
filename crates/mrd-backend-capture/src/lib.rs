#[cfg(any(windows, target_os = "macos"))]
use mrd_pipeline_core::{CapturedFrame, FrameCapture, FrameMemoryKind, PipelineError};
use mrd_plugin_api::{publish_capability, CAPTURE};
use std::ffi::c_void;

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod platform;
#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod platform;
#[cfg(windows)]
#[path = "windows.rs"]
mod platform;
#[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
mod platform {
    pub(super) const TABLE: mrd_capture_api::CaptureApi = mrd_capture_api::CaptureApi {
        list_sources: || Ok(Vec::new()),
    };
}

#[cfg(any(windows, target_os = "macos"))]
struct Capture<T>(T);

#[cfg(any(windows, target_os = "macos"))]
impl<T: FrameCapture> FrameCapture for Capture<T> {
    fn output_memory_kind(&self) -> FrameMemoryKind {
        self.0.output_memory_kind()
    }

    fn capture_frame(&mut self) -> Result<CapturedFrame, PipelineError> {
        self.0.capture_frame()
    }
}

/// # Safety
/// The caller provides a readable build epoch and writable storage for the advertised table.
#[no_mangle]
pub unsafe extern "C" fn mrd_capability_query_v1(
    epoch: *const [u8; 32],
    role: u32,
    table_size: usize,
    out: *mut c_void,
) -> i32 {
    publish_capability(epoch, role, table_size, out, CAPTURE, platform::TABLE)
}
