use crate::{installed_kernel, BackendSource, Kernel, VerifiedImage};
use anyhow::{ensure, Context, Result};
use mrd_plugin_api::{CapabilityQuery, CapabilityTable, CAPABILITY_EPOCH, OK};
use std::{
    collections::BTreeMap,
    mem::{size_of, MaybeUninit},
    sync::{Mutex, OnceLock},
};

// Rust trait objects, shared resource leases and futures can outlive their host.
// Keep successfully queried libraries mapped until process exit.
static CAPABILITY_IMAGES: Mutex<BTreeMap<String, VerifiedImage>> = Mutex::new(BTreeMap::new());

impl Kernel {
    pub fn load_capability<T: CapabilityTable>(&self, id: &str, role: u32) -> Result<T> {
        ensure!(
            id == T::ID && role == T::ROLE,
            "invalid capability table request"
        );
        let entry = self
            .descriptors
            .get(id)
            .with_context(|| format!("capability {id} is not installed"))?;
        ensure!(entry.roles == role, "invalid role for capability {id}");
        let mut images = CAPABILITY_IMAGES
            .lock()
            .map_err(|_| anyhow::anyhow!("capability registry unavailable"))?;
        let query = |image: &VerifiedImage| {
            let entrypoint = unsafe {
                image
                    .library
                    .get::<CapabilityQuery>(b"mrd_capability_query_v1\0")
            }
            .with_context(|| format!("missing {id} capability entry point"))?;
            let mut table = MaybeUninit::<T>::uninit();
            let status = unsafe {
                entrypoint(
                    CAPABILITY_EPOCH,
                    role,
                    size_of::<T>(),
                    table.as_mut_ptr().cast(),
                )
            };
            ensure!(
                status == OK,
                "incompatible {id} capability table ({status})"
            );
            Ok(unsafe { table.assume_init() })
        };
        if let Some(image) = images.get(&entry.sha256) {
            return query(image);
        }
        let image = self.open_image(entry)?;
        let table = query(&image)?;
        images.insert(entry.sha256.clone(), image);
        Ok(table)
    }
}

impl BackendSource {
    pub fn capability<T: CapabilityTable>(&self, id: &str, role: u32) -> Result<T> {
        match self {
            Self::Installed => installed_kernel()?.load_capability(id, role),
            Self::Embedded(kernel) => kernel.load_capability(id, role),
        }
    }
}

/// A call-site cache for an installed capability. Hosts with an explicit
/// catalogue use `BackendSource::capability` and retain their own table.
pub struct CapabilityCache<T> {
    id: &'static str,
    role: u32,
    table: OnceLock<Result<T, String>>,
}

impl<T: CapabilityTable> CapabilityCache<T> {
    pub const fn new(id: &'static str, role: u32) -> Self {
        Self {
            id,
            role,
            table: OnceLock::new(),
        }
    }

    pub fn get(&self) -> Result<&T> {
        match self.table.get_or_init(|| {
            BackendSource::Installed
                .capability(self.id, self.role)
                .map_err(|error| format!("{error:#}"))
        }) {
            Ok(table) => Ok(table),
            Err(error) => anyhow::bail!("{error}"),
        }
    }
}
