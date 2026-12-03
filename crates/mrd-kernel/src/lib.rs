//! Host-independent native backend loader. Each runtime pins its catalogue for its lifetime.
mod capability;
mod codec;
mod resident;
#[cfg(windows)]
mod windows_image;
pub use capability::CapabilityCache;
pub use codec::{BackendDecoder, BackendEncoder, BackendSource, CodecInstance};
pub use resident::{run_installed_resident, HostOpenStatus, ResidentHost};

use anyhow::{bail, ensure, Context, Result};
use ed25519_dalek::{Signature, VerifyingKey};
use libloading::Library;
use mrd_plugin_api::{PluginApi, Query, ABI_V1, DECODE, ENCODE, OK};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    mem::size_of,
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BackendDescriptor {
    pub id: String,
    pub file: String,
    pub sha256: String,
    pub roles: u32,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    abi_major: u32,
    os: String,
    arch: String,
    backends: Vec<BackendDescriptor>,
}

pub struct Kernel {
    envelope: Vec<u8>,
    public_key: [u8; 32],
    fingerprint: [u8; 32],
    root: PathBuf,
    descriptors: BTreeMap<String, BackendDescriptor>,
    loaded: Mutex<BTreeMap<String, Arc<LoadedBackend>>>,
}
pub struct LoadedBackend {
    api: PluginApi,
    _image: VerifiedImage,
}
struct VerifiedImage {
    library: Library,
}
impl Kernel {
    /// The trust key is supplied by the host independently of the backend package.
    pub fn open(root: &Path, public_key: &[u8; 32]) -> Result<Self> {
        let root = fs::canonicalize(root).context("open backend directory")?;
        let mut images = root.clone();
        if cfg!(target_os = "macos") && root.ends_with("Contents/Resources/mrd-plugins") {
            let contents = root.parent().unwrap().parent().unwrap();
            if contents.join("Info.plist").is_file() {
                images = contents.join("Frameworks");
            }
        }
        let read = |name: &str, limit: u64| -> Result<Vec<u8>> {
            let mut data = Vec::new();
            fs::File::open(root.join(name))?
                .take(limit + 1)
                .read_to_end(&mut data)?;
            ensure!(data.len() as u64 <= limit, "oversized {name}");
            Ok(data)
        };
        Self::from_signed_catalog(&images, read("active.json", 1024 * 1024)?, public_key)
    }

    /// A running host may pass its already pinned envelope to a resident through the C ABI.
    pub fn from_signed_catalog(
        images: &Path,
        bytes: Vec<u8>,
        public_key: &[u8; 32],
    ) -> Result<Self> {
        ensure!(bytes.len() <= 1024 * 1024, "oversized catalogue");
        // A single atomically replaceable envelope prevents mixed manifest/signature generations.
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Envelope {
            manifest: String,
            signature: String,
        }
        let envelope: Envelope = serde_json::from_slice(&bytes)?;
        let signature = Signature::from_slice(&hex::decode(envelope.signature)?)?;
        VerifyingKey::from_bytes(public_key)?
            .verify_strict(envelope.manifest.as_bytes(), &signature)
            .context("untrusted backend catalogue")?;
        let manifest: Manifest = serde_json::from_str(&envelope.manifest)?;
        ensure!(manifest.abi_major == ABI_V1, "incompatible backend ABI");
        ensure!(
            manifest.os == std::env::consts::OS && manifest.arch == std::env::consts::ARCH,
            "backend platform mismatch"
        );
        let mut descriptors = BTreeMap::new();
        for entry in manifest.backends {
            ensure!(
                !entry.id.is_empty()
                    && entry.id.len() <= 128
                    && entry
                        .id
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)),
                "invalid backend id"
            );
            let mut components = Path::new(&entry.file).components();
            ensure!(
                matches!(components.next(), Some(Component::Normal(_)))
                    && components.next().is_none()
                    && !entry.file.contains(['/', '\\', ':']),
                "invalid backend filename"
            );
            ensure!(
                hex::decode(&entry.sha256)?.len() == 32
                    && matches!(entry.roles, 1..=4 | 8 | 16 | 32 | 64 | 128),
                "invalid backend descriptor"
            );
            ensure!(
                descriptors.insert(entry.id.clone(), entry).is_none(),
                "duplicate backend id"
            );
        }
        Ok(Self {
            envelope: bytes,
            public_key: *public_key,
            fingerprint: Sha256::digest(envelope.manifest.as_bytes()).into(),
            root: fs::canonicalize(images).context("open backend image directory")?,
            descriptors,
            loaded: Mutex::new(BTreeMap::new()),
        })
    }

    pub fn descriptors(&self) -> impl Iterator<Item = &BackendDescriptor> {
        self.descriptors.values()
    }

    pub fn load(&self, id: &str) -> Result<Arc<LoadedBackend>> {
        let mut loaded = self
            .loaded
            .lock()
            .map_err(|_| anyhow::anyhow!("backend registry unavailable"))?;
        if let Some(backend) = loaded.get(id) {
            return Ok(backend.clone());
        }
        let entry = self
            .descriptors
            .get(id)
            .context("backend is not installed")?;
        ensure!(
            (ENCODE..=(ENCODE | DECODE)).contains(&entry.roles),
            "installed image is not a codec"
        );
        let image = self.open_image(entry)?;
        let query = unsafe { image.library.get::<Query>(b"mrd_plugin_query_v1\0") }
            .context("missing backend ABI entry point")?;
        let mut api = PluginApi::default();
        let status = unsafe { query(ABI_V1, size_of::<PluginApi>(), &mut api) };
        ensure!(
            status == OK
                && api.abi_major == ABI_V1
                && api.struct_size as usize >= size_of::<PluginApi>()
                && api.roles == entry.roles,
            "incompatible backend function table"
        );
        ensure!(
            api.create.is_some() && api.process.is_some() && api.destroy.is_some(),
            "incomplete backend function table"
        );
        let backend = Arc::new(LoadedBackend { api, _image: image });
        loaded.insert(id.to_owned(), backend.clone());
        Ok(backend)
    }
    pub fn fingerprint(&self) -> &[u8; 32] {
        &self.fingerprint
    }

    #[cfg(windows)]
    fn open_image(&self, entry: &BackendDescriptor) -> Result<VerifiedImage> {
        windows_image::open(&self.root, entry)
    }

    #[cfg(not(windows))]
    fn open_image(&self, entry: &BackendDescriptor) -> Result<VerifiedImage> {
        use std::io::Write;
        // Hash exactly the bytes that will be mapped, even if installation is updated concurrently.
        let mut builder = tempfile::Builder::new();
        builder.prefix("mrd-backend-");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(fs::Permissions::from_mode(0o700));
        }
        let directory = builder.tempdir()?;
        let image = directory.path().join(&entry.file);
        let mut source =
            fs::File::open(self.root.join(&entry.file)).context("open installed backend")?;
        ensure!(
            source.metadata()?.is_file(),
            "backend must be a regular file"
        );
        let mut target = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&image)?;
        let mut digest = Sha256::new();
        let mut buffer = [0u8; 65536];
        let mut length = 0u64;
        loop {
            let n = source.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            length += n as u64;
            ensure!(length <= 512 * 1024 * 1024, "oversized backend");
            digest.update(&buffer[..n]);
            target.write_all(&buffer[..n])?;
        }
        drop(target);
        ensure!(
            hex::encode(digest.finalize()) == entry.sha256,
            "backend digest mismatch"
        );
        // Only official code from the pinned catalogue reaches this loader in the service.
        let library = unsafe { Library::new(&image) }.context("load verified backend image")?;
        Ok(VerifiedImage { library })
    }
}

/// An installed service reads its trust anchor beside its own executable, never from a peer or IPC request.
/// Packaging protects that file with the same installation permissions as the executable.
pub fn installed_kernel() -> Result<&'static Kernel> {
    static KERNEL: OnceLock<Result<Kernel, String>> = OnceLock::new();
    match KERNEL.get_or_init(|| open_installed().map_err(|error| format!("{error:#}"))) {
        Ok(kernel) => Ok(kernel),
        Err(error) => bail!("{error}"),
    }
}
fn open_installed() -> Result<Kernel> {
    let exe = std::env::current_exe()?;
    let mut dir = exe.parent().context("executable has no parent")?;
    if cfg!(debug_assertions) && dir.file_name().is_some_and(|part| part == "deps") {
        dir = dir.parent().context("missing development profile")?;
    }
    let mut resources = dir.to_path_buf();
    if cfg!(target_os = "macos") && dir.file_name().is_some_and(|name| name == "MacOS") {
        if let Some(contents) = dir
            .parent()
            .filter(|path| path.ends_with("Contents") && path.join("Info.plist").is_file())
        {
            resources = contents.join("Resources");
        }
    }
    let pinned = match option_env!("MRD_OFFICIAL_PLUGIN_KEY") {
        Some(key) => key.to_owned(),
        None => fs::read_to_string(resources.join("mrd-official.pub"))
            .context("missing installed publisher key")?,
    };
    let key = hex::decode(pinned.trim())?
        .try_into()
        .map_err(|_| anyhow::anyhow!("invalid publisher key length"))?;
    Kernel::open(&resources.join("mrd-plugins"), &key)
}
