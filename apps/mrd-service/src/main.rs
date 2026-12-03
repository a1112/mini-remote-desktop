//! The process identity belongs to this launcher; the service runtime lives in the signed image.
fn main() -> anyhow::Result<()> {
    let status = mrd_kernel::run_installed_resident()?;
    std::process::exit(status);
}
