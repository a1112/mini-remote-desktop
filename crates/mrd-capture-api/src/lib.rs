//! Built-in capture contract shared by the resident, session agent, and capture image.
use anyhow::Result;
use mrd_ipc::CaptureSource;
use mrd_kernel::{BackendSource, CapabilityCache};
use mrd_pipeline_core::FrameCapture;
use mrd_plugin_api::{CapabilityTable, CAPTURE};

#[derive(Clone, Copy)]
pub struct CaptureApi {
    pub list_sources: fn() -> Result<Vec<CaptureSource>>,
    #[cfg(target_os = "macos")]
    pub list_applications: fn() -> Result<Vec<CaptureSource>>,
    #[cfg(target_os = "macos")]
    pub open: fn(MacosSource) -> Result<Box<dyn MacosCapture>>,
    #[cfg(target_os = "macos")]
    pub source_bounds: fn(MacosSource) -> Result<MacosCaptureBounds>,
    #[cfg(target_os = "macos")]
    pub permission_granted: fn() -> bool,
    #[cfg(target_os = "macos")]
    pub highest_refresh_hz: fn() -> Option<u32>,
    #[cfg(target_os = "macos")]
    pub open_synthetic_cv: fn(usize, usize) -> Result<Box<dyn FrameCapture + Send>>,
    #[cfg(target_os = "linux")]
    pub open: fn() -> Result<Box<dyn FrameCapture + Send>>,
    #[cfg(target_os = "linux")]
    pub linux_availability: fn() -> LinuxAvailability,
    #[cfg(windows)]
    pub dxgi_device_names: fn() -> Result<Vec<String>>,
    #[cfg(windows)]
    pub monitor_dimensions: fn() -> Result<Vec<(u32, u32, u32)>>,
    #[cfg(windows)]
    pub open: fn(WindowsSource<'_>) -> Result<Box<dyn WindowsCapture>>,
    #[cfg(windows)]
    pub open_desktop: fn(u32) -> Result<Box<dyn WindowsDesktopCapture>>,
}

// All functions are provided by the official capture image from the same build.
unsafe impl CapabilityTable for CaptureApi {
    const ID: &'static str = "capture";
    const ROLE: u32 = CAPTURE;
}

pub fn capture_api(backends: &BackendSource) -> Result<CaptureApi> {
    static INSTALLED: CapabilityCache<CaptureApi> = CapabilityCache::new("capture", CAPTURE);
    match backends {
        BackendSource::Installed => INSTALLED.get().copied(),
        BackendSource::Embedded(_) => backends.capability("capture", CAPTURE),
    }
}

#[cfg(target_os = "macos")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacosSource {
    Display {
        display_id: u32,
    },
    Window {
        window_id: u32,
    },
    Application {
        display_id: u32,
        pid: i32,
        started_us: u64,
    },
}

#[cfg(target_os = "macos")]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MacosCaptureBounds {
    pub origin_x: f64,
    pub origin_y: f64,
    pub width: f64,
    pub height: f64,
}

#[cfg(target_os = "macos")]
pub trait MacosCapture: FrameCapture + Send {
    fn dimensions(&self) -> (usize, usize);
    fn set_target_dimensions(&mut self, width: usize, height: usize);
    fn set_target_fps(&mut self, fps: u32);
    fn force_cpu_output(&mut self);
}

#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy)]
pub struct LinuxAvailability {
    pub wayland: bool,
    pub pipewire: bool,
    pub x11: bool,
}

#[cfg(windows)]
pub enum WindowsSource<'a> {
    Window(isize),
    WindowShared(isize),
    Monitor(&'a str),
    MonitorIndex(u32),
    DxgiPrimary,
    DxgiDisplay(&'a str),
}

#[cfg(windows)]
pub trait WindowsCapture: FrameCapture + Send {
    fn dimensions(&self) -> (usize, usize);
    fn width(&self) -> usize {
        self.dimensions().0
    }
    fn height(&self) -> usize {
        self.dimensions().1
    }
    fn set_target_dimensions(&mut self, width: usize, height: usize);
    fn start(&mut self) -> Result<()>;
}

#[cfg(windows)]
#[derive(Debug, Clone, Copy)]
pub struct WindowsDesktopBounds {
    pub left: i32,
    pub top: i32,
    pub width: usize,
    pub height: usize,
}

#[cfg(windows)]
pub trait WindowsDesktopCapture: FrameCapture {
    fn source_bounds(&self) -> Result<WindowsDesktopBounds>;
}
