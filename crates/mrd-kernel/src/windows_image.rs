use super::{BackendDescriptor, VerifiedImage};
use anyhow::{ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::{
    fs::{File, OpenOptions},
    io::{self, Read},
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
};

const READ_ATTRIBUTES: u32 = 0x80;
const SHARE_READ: u32 = 1;
const SHARE_WRITE: u32 = 2;
const BACKUP_SEMANTICS: u32 = 0x0200_0000;
const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const REPARSE_POINT: u32 = 0x400;
const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x800;

pub(super) fn open(root: &Path, entry: &BackendDescriptor) -> Result<VerifiedImage> {
    // Pin the resolved directory chain against renames until the loader opens the same file.
    let mut directories: Vec<File> = Vec::new();
    let ancestors: Vec<_> = root.ancestors().collect();
    for directory in ancestors.into_iter().rev() {
        let handle = OpenOptions::new()
            .access_mode(READ_ATTRIBUTES)
            .share_mode(SHARE_READ | SHARE_WRITE)
            .custom_flags(BACKUP_SEMANTICS | OPEN_REPARSE_POINT)
            .open(directory)
            .context("pin backend directory")?;
        let meta = handle.metadata()?;
        ensure!(
            meta.is_dir() && meta.file_attributes() & REPARSE_POINT == 0,
            "invalid backend directory"
        );
        directories.push(handle);
    }
    let path = root.join(&entry.file);
    // Denying write/delete sharing covers the entire interval from verification to mapping.
    let mut file = OpenOptions::new()
        .read(true)
        .share_mode(SHARE_READ)
        .custom_flags(OPEN_REPARSE_POINT)
        .open(&path)
        .context("open installed backend")?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file()
            && meta.file_attributes() & REPARSE_POINT == 0
            && meta.len() <= 512 * 1024 * 1024,
        "invalid backend image"
    );
    let mut digest = Sha256::new();
    io::copy(&mut (&mut file).take(meta.len()), &mut digest)?;
    ensure!(
        hex::encode(digest.finalize()) == entry.sha256,
        "backend digest mismatch"
    );
    let library = unsafe {
        libloading::os::windows::Library::load_with_flags(&path, LOAD_LIBRARY_SEARCH_SYSTEM32)
    }
    .context("load verified backend image")?
    .into();
    Ok(VerifiedImage { library })
}
