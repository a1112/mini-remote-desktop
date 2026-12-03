//! Stable entry point of the signed resident image.
mod embedded;
use mrd_plugin_api::{ResidentApi, ABI_V1, INCOMPATIBLE, INVALID, OK};
use std::{mem::size_of, panic::catch_unwind};

unsafe extern "C" fn run(expected: *const [u8; 32]) -> i32 {
    let Some(expected) = expected.as_ref() else {
        return INVALID;
    };
    catch_unwind(|| {
        let result = mrd_kernel::installed_kernel().and_then(|kernel| {
            if kernel.fingerprint() != expected {
                return Err(
                    std::io::Error::other("backend catalogue changed during startup").into(),
                );
            }
            mrd_service::resident::run()
        });
        match result {
            Ok(()) => 0,
            Err(error) => {
                eprintln!("{error:#}");
                1
            }
        }
    })
    .unwrap_or(1)
}

/// # Safety
/// out must designate out_size bytes of writable, aligned storage.
#[no_mangle]
pub unsafe extern "C" fn mrd_resident_query_v1(
    major: u32,
    out_size: usize,
    out: *mut ResidentApi,
) -> i32 {
    if major != ABI_V1 || out_size < size_of::<ResidentApi>() {
        return INCOMPATIBLE;
    }
    if out.is_null() {
        return INVALID;
    }
    out.write(ResidentApi {
        abi_major: ABI_V1,
        struct_size: size_of::<ResidentApi>() as u32,
        run: Some(run),
    });
    OK
}
