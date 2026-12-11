use super::Capture;
use anyhow::Result;
use mrd_capture_api::{CaptureApi, MacosCapture, MacosCaptureBounds, MacosSource};
use mrd_capture_macos::MacosScreenCapture;
use mrd_ipc::CaptureSource;

#[path = "macos_synthetic.rs"]
mod synthetic;

pub(super) const TABLE: CaptureApi = CaptureApi {
    list_sources,
    list_applications,
    open,
    source_bounds,
    permission_granted: mrd_capture_macos::screen_capture_access_is_granted,
    highest_refresh_hz: mrd_capture_macos::highest_current_display_refresh_hz,
    open_synthetic_cv: synthetic::open,
};

fn open(source: MacosSource) -> Result<Box<dyn MacosCapture>> {
    let capture = match source {
        MacosSource::Display { display_id } => MacosScreenCapture::new_display_id(display_id),
        MacosSource::Window { window_id } => MacosScreenCapture::new_window(window_id),
        MacosSource::Application {
            display_id,
            pid,
            started_us,
        } => MacosScreenCapture::new_application(display_id, pid, started_us),
    }?;
    Ok(Box::new(Capture(capture)))
}

fn source_bounds(source: MacosSource) -> Result<MacosCaptureBounds> {
    let bounds = match source {
        MacosSource::Display { display_id } => mrd_capture_macos::display_input_bounds(display_id),
        MacosSource::Window { window_id } => mrd_capture_macos::window_input_bounds(window_id),
        MacosSource::Application { .. } => anyhow::bail!("application sharing is view-only"),
    }?;
    Ok(MacosCaptureBounds {
        origin_x: bounds.origin_x,
        origin_y: bounds.origin_y,
        width: bounds.width,
        height: bounds.height,
    })
}

impl MacosCapture for Capture<MacosScreenCapture> {
    fn dimensions(&self) -> (usize, usize) {
        (self.0.width(), self.0.height())
    }

    fn set_target_dimensions(&mut self, width: usize, height: usize) {
        self.0.set_target_dimensions(width, height);
    }

    fn set_target_fps(&mut self, fps: u32) {
        self.0.set_target_fps(fps);
    }

    fn force_cpu_output(&mut self) {
        self.0.force_cpu_output();
    }
}

fn list_applications() -> Result<Vec<CaptureSource>> {
    let displays = list_macos_display_capture_sources()?;
    let apps = mrd_capture_macos::enumerate_application_capture_targets()?;
    Ok(apps
        .into_iter()
        .map(|app| {
            let display = displays
                .iter()
                .find(|s| s.id == format!("macos:display:0x{:X}", app.display_id))
                .map(|s| s.title.as_str())
                .unwrap_or("Display");
            CaptureSource {
                id: format!(
                    "macos:application:0x{:X}:{}:{}",
                    app.display_id, app.pid, app.started_us
                ),
                platform: "macos".into(),
                source_kind: "application".into(),
                title: format!("{} · {}", app.name, display),
                class_name: "ScreenCaptureKitApplication".into(),
                width: app.width,
                height: app.height,
                process_id: app.pid as u32,
                app_name: non_empty_string(app.name),
                bundle_identifier: non_empty_string(app.bundle_identifier),
                preview_data_url: None,
                preview_width: None,
                preview_height: None,
            }
        })
        .collect())
}

fn list_sources() -> Result<Vec<CaptureSource>> {
    let mut sources = list_macos_display_capture_sources()?;
    match mrd_capture_macos::enumerate_window_capture_targets() {
        Ok(targets) => {
            sources.extend(targets.into_iter().map(|target| CaptureSource {
                id: format!("macos:window:0x{:X}", target.window_id),
                platform: "macos".to_string(),
                source_kind: "window".to_string(),
                title: target.title,
                class_name: "ScreenCaptureKitWindow".to_string(),
                width: target.width,
                height: target.height,
                process_id: target.process_id,
                app_name: non_empty_string(target.app_name),
                bundle_identifier: non_empty_string(target.bundle_identifier),
                preview_data_url: None,
                preview_width: None,
                preview_height: None,
            }));
        }
        Err(error) if sources.is_empty() => {
            return Err(anyhow::anyhow!(error.to_string()));
        }
        Err(_) => {}
    }

    Ok(sources)
}

fn list_macos_display_capture_sources() -> Result<Vec<CaptureSource>> {
    let targets = mrd_capture_macos::enumerate_display_capture_targets()
        .map_err(|error| anyhow::anyhow!(error.to_string()))?;
    Ok(targets
        .into_iter()
        .map(|target| CaptureSource {
            id: format!("macos:display:0x{:X}", target.display_id),
            platform: "macos".to_string(),
            source_kind: "display".to_string(),
            title: target.title,
            class_name: "ScreenCaptureKitDisplay".to_string(),
            width: target.width,
            height: target.height,
            process_id: 0,
            app_name: Some("Display".to_string()),
            bundle_identifier: None,
            preview_data_url: None,
            preview_width: None,
            preview_height: None,
        })
        .collect())
}

fn non_empty_string(value: String) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}
