fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    println!("cargo:rerun-if-changed=src/system_audio.m");
    cc::Build::new()
        .file("src/system_audio.m")
        .flags(["-fobjc-arc", "-fblocks"])
        .compile("mrd_system_audio");
    for framework in [
        "Foundation",
        "ScreenCaptureKit",
        "CoreMedia",
        "AudioToolbox",
    ] {
        println!("cargo:rustc-link-lib=framework={framework}");
    }
}
