use crate::{guarded, SdkKernel};
use mrd_kernel::ResidentHost;
use mrd_plugin_api::{BytesCallback, FAILED, INVALID, OK};
use std::{ffi::c_void, ptr, slice};

/// # Safety
/// The kernel, 32-byte store key, bounded JSON bytes and output storage must be valid.
#[no_mangle]
pub unsafe extern "C" fn mrd_sdk_host_open(
    kernel: *const SdkKernel,
    options: *const u8,
    len: usize,
    store_key: *const [u8; 32],
    out: *mut *mut ResidentHost,
) -> i32 {
    let Some(out) = out.as_mut() else {
        return INVALID;
    };
    *out = ptr::null_mut();
    let (Some(kernel), Some(key)) = (kernel.as_ref(), store_key.as_ref()) else {
        return INVALID;
    };
    if options.is_null() || len == 0 || len > 65536 {
        return INVALID;
    }
    guarded(
        || match kernel.0.open_host(slice::from_raw_parts(options, len), key) {
            Ok(host) => {
                *out = Box::into_raw(Box::new(host));
                OK
            }
            Err(error) => error
                .downcast_ref::<mrd_kernel::HostOpenStatus>()
                .map_or(FAILED, |status| status.0),
        },
    )
}

/// # Safety
/// The host, readable bounded request and output callback must live through this call.
#[no_mangle]
pub unsafe extern "C" fn mrd_sdk_host_request(
    host: *const ResidentHost,
    request: *const u8,
    len: usize,
    emit: Option<BytesCallback>,
    ctx: *mut c_void,
) -> i32 {
    let (Some(host), Some(emit)) = (host.as_ref(), emit) else {
        return INVALID;
    };
    if request.is_null() || len == 0 || len > 1024 * 1024 {
        return INVALID;
    }
    guarded(|| host.request(slice::from_raw_parts(request, len), emit, ctx))
}

/// # Safety
/// Close once, after all requests and callbacks on this host have returned.
#[no_mangle]
pub unsafe extern "C" fn mrd_sdk_host_close(host: *mut ResidentHost) -> i32 {
    if host.is_null() {
        return INVALID;
    }
    guarded(|| Box::from_raw(host).close())
}
