#[path = "../../../scripts/packaging/macos-swift-rpaths.rs"]
mod swift_runtime;

fn main() {
    swift_runtime::emit();
    tauri_build::build()
}
