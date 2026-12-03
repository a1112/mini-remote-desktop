use mrd_input::{InputCapability, InputInjector};
use std::ffi::c_void;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

#[cfg(windows)]
pub fn open() -> Box<dyn InputInjector> {
    Box::new(windows::WindowsSendInputInjector::new())
}

#[cfg(target_os = "macos")]
fn open() -> Box<dyn InputInjector> {
    Box::new(macos::MacosInputInjector::new())
}

#[cfg(not(any(windows, target_os = "macos")))]
fn open() -> Box<dyn InputInjector> {
    Box::new(mrd_input::UnsupportedInputInjector::new(
        "input injection is not implemented for this platform",
    ))
}

#[cfg(target_os = "macos")]
use macos::is_accessibility_trusted as is_available;
#[cfg(not(target_os = "macos"))]
fn is_available() -> bool {
    cfg!(windows)
}

/// # Safety
/// The epoch pointer and output storage must satisfy the official capability query ABI.
#[no_mangle]
pub unsafe extern "C" fn mrd_capability_query_v1(
    epoch: *const [u8; 32],
    role: u32,
    table_size: usize,
    out: *mut c_void,
) -> i32 {
    mrd_plugin_api::publish_capability(
        epoch,
        role,
        table_size,
        out,
        mrd_plugin_api::INPUT,
        InputCapability { open, is_available },
    )
}
