fn main() {
    #[cfg(feature = "realtime-h264")]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rerun-if-changed=native/realtime_h264.m");
        cc::Build::new()
            .file("native/realtime_h264.m")
            .flag("-fobjc-arc")
            .flag("-fblocks")
            .compile("mrd_realtime_vt");
        println!("cargo:rustc-link-lib=framework=Foundation");
    }
}
