use super::Capture;
use anyhow::{Context, Result};
use mrd_capture_api::{
    CaptureApi, WindowsCapture, WindowsDesktopBounds, WindowsDesktopCapture, WindowsSource,
};
use mrd_capture_dxgi::{DxgiDesktopCapture, DxgiSharedTextureCapture};
use mrd_capture_winrt::WinrtCapture;
use mrd_ipc::CaptureSource;

pub(super) const TABLE: CaptureApi = CaptureApi {
    list_sources,
    dxgi_device_names,
    monitor_dimensions,
    open,
    open_desktop: |index| Ok(Box::new(Capture(DxgiDesktopCapture::new_for_index(index)?))),
};

fn open(source: WindowsSource<'_>) -> Result<Box<dyn WindowsCapture>> {
    match source {
        WindowsSource::DxgiPrimary => {
            Ok(Box::new(Capture(DxgiSharedTextureCapture::new_primary()?)))
        }
        WindowsSource::DxgiDisplay(device_name) => Ok(Box::new(Capture(
            DxgiSharedTextureCapture::new_for_device_name(device_name)?,
        ))),
        source => {
            let capture = match source {
                WindowsSource::Window(hwnd) => WinrtCapture::from_window_handle(hwnd)?,
                WindowsSource::WindowShared(hwnd) => {
                    WinrtCapture::from_window_handle_shared_texture(hwnd)?
                }
                WindowsSource::Monitor(device_name) => {
                    WinrtCapture::from_monitor_device_name(device_name).with_context(|| {
                        format!("WinRT monitor capture by device name '{device_name}' failed")
                    })?
                }
                WindowsSource::MonitorIndex(index) => WinrtCapture::from_monitor_index(index)?,
                _ => unreachable!(),
            };
            Ok(Box::new(Capture(capture)))
        }
    }
}

fn dxgi_device_names() -> Result<Vec<String>> {
    Ok(mrd_capture_dxgi::enumerate_dxgi_output_targets()?
        .into_iter()
        .map(|target| target.device_name)
        .collect())
}

fn monitor_dimensions() -> Result<Vec<(u32, u32, u32)>> {
    let count = mrd_capture_winrt::get_monitor_count()?;
    let mut dimensions = Vec::with_capacity(count);
    for index in 0..count as u32 {
        if let Ok(capture) = WinrtCapture::from_monitor_index(index) {
            dimensions.push((index, capture.width() as u32, capture.height() as u32));
        }
    }
    Ok(dimensions)
}

impl WindowsCapture for Capture<WinrtCapture> {
    fn dimensions(&self) -> (usize, usize) {
        (self.0.width(), self.0.height())
    }

    fn set_target_dimensions(&mut self, width: usize, height: usize) {
        self.0.set_target_dimensions(width, height);
    }

    fn start(&mut self) -> Result<()> {
        Ok(self.0.start()?)
    }
}

impl WindowsCapture for Capture<DxgiSharedTextureCapture> {
    fn dimensions(&self) -> (usize, usize) {
        (self.0.width(), self.0.height())
    }

    fn set_target_dimensions(&mut self, width: usize, height: usize) {
        self.0.set_target_dimensions(width, height);
    }

    fn start(&mut self) -> Result<()> {
        Ok(())
    }
}

impl WindowsDesktopCapture for Capture<DxgiDesktopCapture> {
    fn source_bounds(&self) -> Result<WindowsDesktopBounds> {
        let bounds = self.0.source_bounds()?;
        Ok(WindowsDesktopBounds {
            left: bounds.left,
            top: bounds.top,
            width: bounds.width,
            height: bounds.height,
        })
    }
}

fn list_sources() -> Result<Vec<CaptureSource>> {
    let targets = mrd_capture_winrt::enumerate_window_capture_targets()?;

    Ok(targets
        .into_iter()
        .map(|target| CaptureSource {
            id: format!("windows:window:0x{:X}", target.hwnd as usize),
            platform: "windows".to_string(),
            source_kind: "window".to_string(),
            title: target.title,
            class_name: target.class_name,
            width: target.width,
            height: target.height,
            process_id: target.process_id,
            app_name: None,
            bundle_identifier: None,
            preview_data_url: None,
            preview_width: None,
            preview_height: None,
        })
        .collect())
}
