//! Persistent machine credentials delivered by the system service manager.
use mrd_store_sqlite::{AeadSecretProtector, SecretProtector};
use std::{
    fs::{File, OpenOptions},
    io::Read,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::Arc,
};
use zeroize::Zeroizing;

fn systemd_directory(name: &str) -> Result<PathBuf, String> {
    let value = std::env::var_os(name).ok_or_else(|| format!("systemd did not provide {name}"))?;
    let mut dirs = std::env::split_paths(&value);
    let dir = dirs
        .next()
        .filter(|p| p.is_absolute())
        .ok_or_else(|| format!("invalid {name}"))?;
    if dirs.next().is_some() {
        return Err(format!("expected one {name}"));
    }
    Ok(dir)
}

pub fn protected_product_data_dir() -> Result<PathBuf, String> {
    let dir = systemd_directory("STATE_DIRECTORY")?;
    let meta = std::fs::symlink_metadata(&dir).map_err(|e| e.to_string())?;
    if !meta.is_dir() || meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
        return Err("systemd state directory must be private to the service account".into());
    }
    Ok(dir)
}

pub fn platform_secret_protector() -> Result<Arc<dyn SecretProtector>, String> {
    read_protector(&systemd_directory("CREDENTIALS_DIRECTORY")?)
}

fn read_protector(dir: &Path) -> Result<Arc<dyn SecretProtector>, String> {
    let path = dir.join("mrd-store-key");
    let mut file: File = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|e| format!("open systemd credential: {e}"))?;
    let meta = file.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file()
        || meta.mode() & 0o077 != 0
        || (meta.uid() != 0 && meta.uid() != unsafe { libc::geteuid() })
    {
        return Err("invalid systemd credential ownership or permissions".into());
    }
    let mut key = Zeroizing::new([0u8; 32]);
    file.read_exact(&mut *key)
        .map_err(|_| "expected 32-byte store credential")?;
    let mut extra = [0u8; 1];
    if file.read(&mut extra).map_err(|e| e.to_string())? != 0 {
        return Err("oversized store credential".into());
    }
    Ok(Arc::new(AeadSecretProtector::from_key(*key)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};

    #[test]
    fn accepts_one_private_systemd_credential_and_rejects_replacements() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("mrd-store-key");
        std::fs::write(&path, [3; 32]).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o400)).unwrap();
        let cipher = read_protector(root.path()).unwrap();
        let sealed = cipher.protect(b"test", b"machine identity").unwrap();
        assert_eq!(
            &*cipher.unprotect(b"test", &sealed).unwrap(),
            b"machine identity"
        );
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(read_protector(root.path()).is_err());
        std::fs::rename(&path, root.path().join("other")).unwrap();
        symlink("other", &path).unwrap();
        assert!(read_protector(root.path()).is_err());
    }
}
