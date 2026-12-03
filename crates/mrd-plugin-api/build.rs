use sha2::{Digest, Sha256};
use std::{env, fs, path::Path, process::Command};

fn hash_source(workspace: &Path, path: &Path, hash: &mut Sha256) {
    println!("cargo:rerun-if-changed={}", path.display());
    if path.is_dir() {
        let mut entries = fs::read_dir(path)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect::<Vec<_>>();
        entries.sort();
        for entry in entries {
            hash_source(workspace, &entry, hash);
        }
    } else {
        let name = path.strip_prefix(workspace).unwrap().to_string_lossy();
        let data = fs::read(path).unwrap();
        hash.update(name.as_bytes());
        hash.update([0]);
        hash.update((data.len() as u64).to_le_bytes());
        hash.update(data);
    }
}

fn main() {
    let manifest = env::var_os("CARGO_MANIFEST_DIR").unwrap();
    let workspace = Path::new(&manifest).ancestors().nth(2).unwrap();
    let version = Command::new(env::var_os("RUSTC").unwrap())
        .arg("-vV")
        .output()
        .expect("identify rustc");
    assert!(version.status.success());
    let mut hash = Sha256::new();
    hash.update(version.stdout);
    for key in ["TARGET", "PROFILE", "CARGO_ENCODED_RUSTFLAGS"] {
        hash.update(key.as_bytes());
        hash.update(env::var(key).unwrap_or_default().as_bytes());
        hash.update([0]);
    }
    for name in ["Cargo.lock", "Cargo.toml", ".cargo/config.toml"] {
        hash_source(workspace, &workspace.join(name), &mut hash);
    }
    let mut crates = fs::read_dir(workspace.join("crates"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect::<Vec<_>>();
    crates.sort();
    // Rust types cross this boundary. Fingerprint the interface crates and the
    // workspace crates whose public types occur in the official function tables.
    for path in crates {
        let name = path.file_name().unwrap().to_string_lossy();
        if name.ends_with("-api")
            || matches!(
                name.as_ref(),
                "mrd-pipeline-core"
                    | "mrd-proto"
                    | "mrd-input"
                    | "mrd-audio"
                    | "mrd-application"
                    | "mrd-session"
                    | "mrd-ipc"
                    | "mrd-agent-ipc"
            )
        {
            hash_source(workspace, &path.join("Cargo.toml"), &mut hash);
            hash_source(workspace, &path.join("src"), &mut hash);
        }
    }
    let target = env::var_os("OUT_DIR").unwrap();
    fs::write(Path::new(&target).join("capability-epoch"), hash.finalize()).unwrap();
}
