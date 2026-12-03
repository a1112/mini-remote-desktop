use mrd_plugin_api::{BytesCallback, EmbeddedApi, PinnedCatalog, ABI_V1, INCOMPATIBLE};
use std::{
    ffi::CStr,
    mem::size_of,
    panic::{catch_unwind, AssertUnwindSafe},
    path::Path,
};
fn guarded(f: impl FnOnce() -> i32) -> i32 {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(FAILED)
}
use mrd_plugin_api::{FAILED, INVALID, OK};
use mrd_service::{embedded::EmbeddedHost, lan_discovery::LanDiscoveryConfig};
use mrd_store_sqlite::AeadSecretProtector;
use serde::Deserialize;
use std::{ffi::c_void, net::SocketAddr, path::PathBuf, ptr, slice, sync::Arc, time::Duration};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Options {
    data_directory: PathBuf,
    device_name: String,
    #[serde(default)]
    discovery_port: Option<u16>,
    #[serde(default)]
    broadcast: bool,
    #[serde(default)]
    probe_endpoints: Vec<SocketAddr>,
}

pub struct SdkHost {
    runtime: tokio::runtime::Runtime,
    host: EmbeddedHost,
}

/// # Safety
/// The kernel, 32-byte store key, bounded JSON bytes and output storage must be valid.
unsafe extern "C" fn host_open(
    catalog: *const PinnedCatalog,
    options: *const u8,
    len: usize,
    store_key: *const [u8; 32],
    out: *mut *mut c_void,
) -> i32 {
    let Some(out) = out.as_mut() else {
        return INVALID;
    };
    *out = ptr::null_mut();
    let (Some(catalog), Some(key)) = (catalog.as_ref(), store_key.as_ref()) else {
        return INVALID;
    };
    if options.is_null() || len == 0 || len > 65536 {
        return INVALID;
    }
    guarded(|| {
        let Some(publisher) = catalog.public_key.as_ref() else {
            return INVALID;
        };
        if catalog.image_dir.is_null()
            || catalog.envelope.is_null()
            || catalog.envelope_len == 0
            || catalog.envelope_len > 1024 * 1024
        {
            return INVALID;
        }
        let Ok(directory) = CStr::from_ptr(catalog.image_dir).to_str() else {
            return INVALID;
        };
        let envelope = slice::from_raw_parts(catalog.envelope, catalog.envelope_len);
        let Ok(kernel) = mrd_kernel::Kernel::from_signed_catalog(
            Path::new(directory),
            envelope.to_vec(),
            publisher,
        ) else {
            return FAILED;
        };
        let Ok(options) = serde_json::from_slice::<Options>(slice::from_raw_parts(options, len))
        else {
            return INVALID;
        };
        if options.discovery_port == Some(0) || options.probe_endpoints.len() > 64 {
            return INVALID;
        }
        let discovery = LanDiscoveryConfig {
            enabled: options.discovery_port.is_some(),
            discovery_port: options.discovery_port.unwrap_or_default(),
            broadcast_enabled: options.broadcast,
            probe_endpoints: options.probe_endpoints,
            ..Default::default()
        };
        let Ok(protector) = AeadSecretProtector::from_key(*key) else {
            return FAILED;
        };
        let Ok(runtime) = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .worker_threads(2)
            .build()
        else {
            return FAILED;
        };
        let Ok(host) = runtime.block_on(EmbeddedHost::open(
            &options.data_directory,
            Arc::new(protector),
            Arc::new(kernel),
            &options.device_name,
            discovery,
        )) else {
            return FAILED;
        };
        *out = Box::into_raw(Box::new(SdkHost { runtime, host })).cast();
        OK
    })
}

/// # Safety
/// The caller owns a live host, a readable JSON request and a synchronous output callback.
unsafe extern "C" fn host_request(
    host: *const c_void,
    request: *const u8,
    len: usize,
    emit: Option<BytesCallback>,
    context: *mut c_void,
) -> i32 {
    let (Some(host), Some(emit)) = (host.cast::<SdkHost>().as_ref(), emit) else {
        return INVALID;
    };
    if request.is_null() || len == 0 || len > 1024 * 1024 {
        return INVALID;
    }
    guarded(|| {
        let Ok(message) = serde_json::from_slice(slice::from_raw_parts(request, len)) else {
            return INVALID;
        };
        let response = host.runtime.block_on(host.host.request(message));
        match serde_json::to_vec(&response) {
            Ok(bytes) => emit(context, bytes.as_ptr(), bytes.len()),
            Err(_) => FAILED,
        }
    })
}

/// # Safety
/// Close once, after every outstanding request and callback has returned.
unsafe extern "C" fn host_close(host: *mut c_void) -> i32 {
    if host.is_null() {
        return INVALID;
    }
    guarded(|| {
        let SdkHost { runtime, host } = *Box::from_raw(host.cast::<SdkHost>());
        let status = runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(10), host.shutdown()).await
        });
        runtime.shutdown_timeout(Duration::from_secs(5));
        if matches!(status, Ok(Ok(()))) {
            OK
        } else {
            FAILED
        }
    })
}

/// # Safety
/// out must designate out_size bytes of writable, aligned storage.
#[no_mangle]
pub unsafe extern "C" fn mrd_embedded_query_v1(
    major: u32,
    out_size: usize,
    out: *mut EmbeddedApi,
) -> i32 {
    if major != ABI_V1 || out_size < size_of::<EmbeddedApi>() {
        return INCOMPATIBLE;
    }
    if out.is_null() {
        return INVALID;
    }
    out.write(EmbeddedApi {
        abi_major: ABI_V1,
        struct_size: size_of::<EmbeddedApi>() as u32,
        open: Some(host_open),
        request: Some(host_request),
        close: Some(host_close),
    });
    OK
}
