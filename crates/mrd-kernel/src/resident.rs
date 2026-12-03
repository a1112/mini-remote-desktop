use super::{installed_kernel, Kernel, VerifiedImage};
use anyhow::{ensure, Context, Result};
use mrd_plugin_api::*;
use std::{
    ffi::{c_void, CString},
    mem::size_of,
    ptr::{self, NonNull},
    sync::Mutex,
};

// A resident can register native callbacks and TLS destructors. Keep its code mapped until
// process exit. Switching resident generations requires a restart even after the last host closes.
static RESIDENT_IMAGE: Mutex<Option<(String, &'static VerifiedImage)>> = Mutex::new(None);

#[derive(Debug)]
pub struct HostOpenStatus(pub i32);
impl std::fmt::Display for HostOpenStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "embedded host open returned {}", self.0)
    }
}
impl std::error::Error for HostOpenStatus {}

impl Kernel {
    fn resident_image(&self) -> Result<&'static VerifiedImage> {
        let entry = self
            .descriptors
            .get("resident")
            .context("resident kernel is not installed")?;
        ensure!(entry.roles == RESIDENT, "invalid resident descriptor");
        let mut current = RESIDENT_IMAGE
            .lock()
            .map_err(|_| anyhow::anyhow!("resident registry unavailable"))?;
        if let Some((digest, image)) = current.as_ref() {
            ensure!(
                digest == &entry.sha256,
                "restart required to load a different resident"
            );
            return Ok(*image);
        }
        let image = Box::leak(Box::new(self.open_image(entry)?));
        *current = Some((entry.sha256.clone(), image));
        Ok(image)
    }

    pub fn open_host(&self, options: &[u8], store_key: &[u8; 32]) -> Result<ResidentHost> {
        let image = self.resident_image()?;
        let query = unsafe {
            image
                .library
                .get::<EmbeddedQuery>(b"mrd_embedded_query_v1\0")
        }
        .context("missing embedded host ABI")?;
        let mut api = EmbeddedApi::default();
        let status = unsafe { query(ABI_V1, size_of::<EmbeddedApi>(), &mut api) };
        ensure!(
            status == OK
                && api.abi_major == ABI_V1
                && api.struct_size as usize >= size_of::<EmbeddedApi>(),
            "incompatible embedded host ABI"
        );
        let open = api.open.context("missing embedded host open entry")?;
        let request = api.request.context("missing embedded host request entry")?;
        let close = api.close.context("missing embedded host close entry")?;
        let directory = CString::new(
            self.root
                .to_str()
                .context("expected UTF-8 image directory")?,
        )?;
        let catalog = PinnedCatalog {
            image_dir: directory.as_ptr(),
            envelope: self.envelope.as_ptr(),
            envelope_len: self.envelope.len(),
            public_key: &self.public_key,
        };
        let mut handle = ptr::null_mut();
        let status = unsafe {
            open(
                &catalog,
                options.as_ptr(),
                options.len(),
                store_key,
                &mut handle,
            )
        };
        if status != OK {
            return Err(HostOpenStatus(status).into());
        }
        Ok(ResidentHost {
            handle: NonNull::new(handle).context("resident returned a null host")?,
            request,
            close,
        })
    }
}

pub struct ResidentHost {
    handle: NonNull<c_void>,
    request: HostRequest,
    close: HostClose,
}

impl ResidentHost {
    /// # Safety
    /// The callback and its context must be valid for the call. Concurrent requests are supported.
    pub unsafe fn request(&self, message: &[u8], emit: BytesCallback, context: *mut c_void) -> i32 {
        (self.request)(
            self.handle.as_ptr(),
            message.as_ptr(),
            message.len(),
            Some(emit),
            context,
        )
    }
    pub fn close(self) -> i32 {
        let this = std::mem::ManuallyDrop::new(self);
        unsafe { (this.close)(this.handle.as_ptr()) }
    }
}
impl Drop for ResidentHost {
    fn drop(&mut self) {
        unsafe {
            (self.close)(self.handle.as_ptr());
        }
    }
}

/// Start the resident pinned by the executable's catalogue. The process keeps its SCM/OS identity.
pub fn run_installed_resident() -> Result<i32> {
    let kernel = installed_kernel()?;
    let image = kernel.resident_image()?;
    let query = unsafe {
        image
            .library
            .get::<ResidentQuery>(b"mrd_resident_query_v1\0")
    }
    .context("missing resident ABI entry point")?;
    let mut api = ResidentApi::default();
    let status = unsafe { query(ABI_V1, size_of::<ResidentApi>(), &mut api) };
    ensure!(
        status == OK
            && api.abi_major == ABI_V1
            && api.struct_size as usize >= size_of::<ResidentApi>(),
        "incompatible resident ABI"
    );
    let run = api.run.context("missing resident entry")?;
    Ok(unsafe { run(kernel.fingerprint()) })
}
