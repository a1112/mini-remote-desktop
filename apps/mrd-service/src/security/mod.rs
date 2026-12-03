//! Platform secret-protection adapters for service-owned machine state.

#[cfg(target_os = "macos")]
mod macos_keychain;
#[cfg(target_os = "macos")]
mod macos_user_storage;
#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
mod unsupported;
#[cfg(windows)]
mod windows_dpapi;

#[cfg(target_os = "macos")]
pub use macos_keychain::{
    authorize_keychain_access, existing_secret_protector_read_only, platform_secret_protector,
};
#[cfg(target_os = "macos")]
pub use macos_user_storage::{
    ensure_protected_product_data_dir, protected_product_data_dir, verify_owner_only_file,
    verify_protected_product_data_dir,
};
#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub use unsupported::{platform_secret_protector, UnsupportedSecretProtector};
#[cfg(windows)]
pub use windows_dpapi::{
    ensure_protected_product_data_dir, platform_secret_protector, protected_product_data_dir,
    verify_protected_product_data_dir, DpapiMachineProtector, ProductDirectoryAclPolicy,
};

#[cfg(any(target_os = "linux", all(test, unix)))]
pub(crate) mod linux_systemd;
#[cfg(target_os = "linux")]
pub use linux_systemd::{platform_secret_protector, protected_product_data_dir};
