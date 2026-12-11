//! Persistent machine credentials delivered by the system service manager.
use mrd_store_sqlite::{AeadSecretProtector, SecretProtector};
#[cfg(target_os = "linux")]
use std::os::fd::AsRawFd;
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
    let uid = unsafe { libc::geteuid() };
    if !meta.is_file()
        || (meta.uid() != 0 && meta.uid() != uid)
        || (meta.mode() & 0o077 != 0 && !has_private_systemd_acl(&file, &meta, uid))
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

// In a systemd credential tmpfs, the POSIX ACL mask occupies the group
// mode bits. Require the exact read grant to the service UID and no group grant.
const SYSTEMD_CREDENTIAL_ACL_SIZE: usize = 4 + 5 * 8;
#[cfg(target_os = "linux")]
const SYSTEMD_CREDENTIAL_ACL: &std::ffi::CStr = c"system.posix_acl_access";

#[cfg(target_os = "linux")]
fn has_private_systemd_acl(file: &File, meta: &std::fs::Metadata, uid: u32) -> bool {
    if uid == 0 || meta.uid() != 0 || meta.gid() != 0 || meta.mode() & 0o7777 != 0o440 {
        return false;
    }
    let mut acl = [0_u8; SYSTEMD_CREDENTIAL_ACL_SIZE];
    // SAFETY: the live descriptor and fixed-size output buffer remain valid
    // for the call. The ACL is read from the same file as the credential.
    let len = unsafe {
        libc::fgetxattr(
            file.as_raw_fd(),
            SYSTEMD_CREDENTIAL_ACL.as_ptr(),
            acl.as_mut_ptr().cast(),
            acl.len(),
        )
    };
    len == acl.len() as isize && private_reader_acl(&acl, uid)
}

#[cfg(not(target_os = "linux"))]
fn has_private_systemd_acl(_file: &File, _meta: &std::fs::Metadata, _uid: u32) -> bool {
    false
}

fn private_reader_acl(acl: &[u8; SYSTEMD_CREDENTIAL_ACL_SIZE], uid: u32) -> bool {
    const UNDEFINED_ID: u32 = u32::MAX;
    let entries: [(u16, u16, u32); 5] = [
        (0x01, 0x04, UNDEFINED_ID), // Owner read
        (0x02, 0x04, uid),          // Named service user read
        (0x04, 0x00, UNDEFINED_ID), // Owning group denied
        (0x10, 0x04, UNDEFINED_ID), // Read mask
        (0x20, 0x00, UNDEFINED_ID), // Other users denied
    ];
    acl[..4] == 2_u32.to_le_bytes()
        && acl[4..]
            .chunks_exact(8)
            .zip(entries)
            .all(|(entry, (tag, permissions, id))| {
                entry[..2] == tag.to_le_bytes()
                    && entry[2..4] == permissions.to_le_bytes()
                    && entry[4..] == id.to_le_bytes()
            })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};

    #[test]
    fn systemd_acl_grants_only_the_expected_user_read_access() {
        let acl = [
            2, 0, 0, 0, 1, 0, 4, 0, 255, 255, 255, 255, 2, 0, 4, 0, 245, 1, 0, 0, 4, 0, 0, 0, 255,
            255, 255, 255, 16, 0, 4, 0, 255, 255, 255, 255, 32, 0, 0, 0, 255, 255, 255, 255,
        ];
        assert!(private_reader_acl(&acl, 501));
        assert!(!private_reader_acl(&acl, 502));
        let mut with_group_reader = acl;
        with_group_reader[22] = 4;
        assert!(!private_reader_acl(&with_group_reader, 501));
    }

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
