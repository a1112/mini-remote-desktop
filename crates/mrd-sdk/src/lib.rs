//! C SDK. All foreign borrows end before the entry point returns.
mod session;
use mrd_kernel::{CodecInstance, Kernel};
use mrd_plugin_api::*;
use std::sync::Arc;
use std::{
    ffi::{c_char, c_void, CStr},
    panic::{catch_unwind, AssertUnwindSafe},
    path::Path,
    ptr,
};

pub struct SdkKernel(Arc<Kernel>);

fn guarded(f: impl FnOnce() -> i32) -> i32 {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(FAILED)
}

#[no_mangle]
pub extern "C" fn mrd_sdk_abi_version() -> u32 {
    ABI_V1
}

/// # Safety
/// Arguments must be valid, with a nul-terminated UTF-8 path and 32 readable key bytes.
#[no_mangle]
pub unsafe extern "C" fn mrd_sdk_open(
    directory: *const c_char,
    key: *const [u8; 32],
    out: *mut *mut SdkKernel,
) -> i32 {
    let Some(out) = out.as_mut() else {
        return INVALID;
    };
    *out = ptr::null_mut();
    if directory.is_null() || key.is_null() {
        return INVALID;
    }
    guarded(|| {
        let Ok(dir) = CStr::from_ptr(directory).to_str() else {
            return INVALID;
        };
        match Kernel::open(Path::new(dir), &*key) {
            Ok(k) => {
                *out = Box::into_raw(Box::new(SdkKernel(Arc::new(k))));
                OK
            }
            Err(_) => FAILED,
        }
    })
}
/// # Safety
/// Release a live kernel handle once, after all calls using it have returned.
#[no_mangle]
pub unsafe extern "C" fn mrd_sdk_close(handle: *mut SdkKernel) {
    if !handle.is_null() {
        drop(Box::from_raw(handle));
    }
}
/// # Safety
/// Pointers must identify live handles, a nul-terminated id, readable config and writable storage.
#[no_mangle]
pub unsafe extern "C" fn mrd_sdk_create_codec(
    kernel: *const SdkKernel,
    id: *const c_char,
    config: *const CodecConfig,
    out: *mut *mut CodecInstance,
) -> i32 {
    let Some(out) = out.as_mut() else {
        return INVALID;
    };
    *out = ptr::null_mut();
    let (Some(k), Some(c)) = (kernel.as_ref(), config.as_ref()) else {
        return INVALID;
    };
    if id.is_null() {
        return INVALID;
    }
    guarded(|| {
        let Ok(name) = CStr::from_ptr(id).to_str() else {
            return INVALID;
        };
        match k.0.create_codec(name, c) {
            Ok(instance) => {
                *out = Box::into_raw(Box::new(instance));
                OK
            }
            Err(_) => FAILED,
        }
    })
}
/// # Safety
/// The codec must be exclusively borrowed. Host callbacks obey mrd_plugin.h.
#[no_mangle]
pub unsafe extern "C" fn mrd_sdk_process(
    handle: *mut CodecInstance,
    input: *const Packet,
    emit: Option<Emit>,
    user: *mut c_void,
) -> i32 {
    let (Some(codec), Some(input), Some(emit)) = (handle.as_mut(), input.as_ref(), emit) else {
        return INVALID;
    };
    guarded(|| codec.process(input, emit, user))
}
/// # Safety
/// Release a live codec handle once.
#[no_mangle]
pub unsafe extern "C" fn mrd_sdk_destroy_codec(handle: *mut CodecInstance) {
    if !handle.is_null() {
        drop(Box::from_raw(handle));
    }
}
/// # Safety
/// The callback borrows the returned JSON only for the duration of this call.
#[no_mangle]
pub unsafe extern "C" fn mrd_sdk_backends(
    kernel: *const SdkKernel,
    emit: Option<BytesCallback>,
    user: *mut c_void,
) -> i32 {
    let (Some(k), Some(emit)) = (kernel.as_ref(), emit) else {
        return INVALID;
    };
    guarded(
        || match serde_json::to_vec(&k.0.descriptors().collect::<Vec<_>>()) {
            Ok(bytes) => emit(user, bytes.as_ptr(), bytes.len()),
            Err(_) => FAILED,
        },
    )
}
