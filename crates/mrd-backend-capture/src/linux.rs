use anyhow::{Context, Result};
use mrd_capture_api::{CaptureApi, LinuxAvailability};
use mrd_capture_pipewire::PipewireScreenCapture;
use mrd_ipc::CaptureSource;
use mrd_pipeline_core::FrameCapture;
use std::sync::OnceLock;
use tokio::runtime::Runtime;

pub(super) const TABLE: CaptureApi = CaptureApi {
    list_sources,
    open,
    linux_availability: || LinuxAvailability {
        wayland: PipewireScreenCapture::is_wayland_available(),
        pipewire: PipewireScreenCapture::is_pipewire_available(),
        x11: PipewireScreenCapture::is_x11_available(),
    },
};

fn open() -> Result<Box<dyn FrameCapture + Send>> {
    let mut capture = PipewireScreenCapture::new().context("Linux capture init failed")?;
    // The portal owns a background D-Bus connection. Keep its reactor alive
    // between calls and independent of whichever runtime owns the session.
    static RUNTIME: OnceLock<Result<Runtime, std::io::Error>> = OnceLock::new();
    let runtime = RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .thread_name("mrd-capture-portal")
                .enable_all()
                .build()
        })
        .as_ref()
        .map_err(|error| anyhow::anyhow!("create Linux capture runtime failed: {error}"))?;
    runtime
        .block_on(capture.start_session())
        .context("Linux capture session start failed")?;
    Ok(Box::new(capture))
}

fn list_sources() -> Result<Vec<CaptureSource>> {
    let mut sources = Vec::new();
    let display_targets = PipewireScreenCapture::get_display_targets()
        .map_err(|error| anyhow::anyhow!(error.to_string()))?;
    sources.extend(display_targets.into_iter().map(|target| CaptureSource {
        id: format!("linux:display:{}", target.id),
        platform: "linux".to_string(),
        source_kind: "display".to_string(),
        title: target.name,
        class_name: linux_capture_backend_label().to_string(),
        width: target.width,
        height: target.height,
        process_id: 0,
        app_name: Some("Display".to_string()),
        bundle_identifier: None,
        preview_data_url: None,
        preview_width: None,
        preview_height: None,
    }));

    if let Ok(window_targets) = PipewireScreenCapture::get_window_targets() {
        sources.extend(window_targets.into_iter().map(|target| CaptureSource {
            id: format!("linux:window:{}", target.id),
            platform: "linux".to_string(),
            source_kind: "window".to_string(),
            title: target.title,
            class_name: linux_capture_backend_label().to_string(),
            width: target.width,
            height: target.height,
            process_id: 0,
            app_name: Some(target.app_name),
            bundle_identifier: None,
            preview_data_url: None,
            preview_width: None,
            preview_height: None,
        }));
    }

    Ok(sources)
}

fn linux_capture_backend_label() -> &'static str {
    if PipewireScreenCapture::is_wayland_available() {
        "PipeWirePortal"
    } else if PipewireScreenCapture::is_x11_available() {
        "X11ScreenCapture"
    } else {
        "LinuxFallbackCapture"
    }
}
