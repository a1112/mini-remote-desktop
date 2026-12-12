use std::{
    env,
    mem::size_of,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, Sender, TryRecvError},
        Arc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use anyhow::{bail, Context, Result};
use windows::{
    core::{w, BOOL, PCWSTR},
    Win32::{
        Foundation::{
            GetLastError, COLORREF, ERROR_CLASS_ALREADY_EXISTS, HINSTANCE, HWND, LPARAM, LRESULT,
            RECT, WPARAM,
        },
        Graphics::Gdi::{
            BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject,
            EnumDisplayMonitors, FillRect, GdiFlush, GetDC, GetMonitorInfoW, GetStockObject,
            ReleaseDC, SelectObject, SetDCBrushColor, SetStretchBltMode, StretchDIBits, BITMAPINFO,
            BITMAPINFOHEADER, BI_RGB, BLACK_BRUSH, COLORONCOLOR, DC_BRUSH, DIB_RGB_COLORS, HBITMAP,
            HBRUSH, HDC, HGDIOBJ, HMONITOR, MONITORINFO, SRCCOPY,
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            HiDpi::{
                SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT,
                DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            },
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect,
                IsWindow, IsWindowVisible, PeekMessageW, RegisterClassW, SetWindowPos, ShowWindow,
                TranslateMessage, HWND_TOPMOST, MONITORINFOF_PRIMARY, MSG, PM_REMOVE,
                SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_SHOWNOACTIVATE, WNDCLASSW,
                WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
            },
        },
    },
};

const WINDOW_CLASS: PCWSTR = w!("MRDLoopbackFixture");
const TILE_COLUMNS: i32 = 8;
const TILE_ROWS: i32 = 6;

/// Owns an independently paced capture source and a D3D11 presentation target.
/// Pump receiver messages and drop this fixture on its creating thread.
pub struct LoopbackWindows {
    source: AnimatedSource,
    source_monitor_origin: (i32, i32),
    receiver: Window,
    render_monitor_origin: (i32, i32),
    receiver_size: (u32, u32),
    _dpi: ThreadDpi,
}

impl LoopbackWindows {
    pub fn start_animation(width: u32, height: u32, fps: u32) -> Result<Self> {
        let width = i32::try_from(width).context("window width exceeds Win32 limits")?;
        let height = i32::try_from(height).context("window height exceeds Win32 limits")?;
        if width < TILE_COLUMNS || height < TILE_ROWS {
            bail!("source client area is too small for the fixture pattern");
        }
        if fps == 0 {
            bail!("source animation frame rate must be greater than zero");
        }
        let period = Duration::from_secs_f64(1.0 / f64::from(fps));
        if period.is_zero() {
            bail!("source animation period is below timer resolution");
        }
        let dpi = ThreadDpi::set()?;
        let monitors = monitor_layout()?;
        let source_monitor = monitors
            .iter()
            .position(|monitor| {
                monitor.rcMonitor.right - monitor.rcMonitor.left >= width
                    && monitor.rcMonitor.bottom - monitor.rcMonitor.top >= height
            })
            .with_context(|| format!("no monitor can display a {width}x{height} source window"))?;
        let bounds = monitors[source_monitor].rcMonitor;
        let receiver_monitor = monitors
            .iter()
            .enumerate()
            .filter(|(index, _)| *index != source_monitor)
            .map(|(_, monitor)| monitor.rcMonitor)
            .max_by_key(|bounds| {
                i64::from((bounds.right - bounds.left).min(width))
                    * i64::from((bounds.bottom - bounds.top).min(height))
            });
        let render_monitor_bounds = receiver_monitor.unwrap_or(bounds);
        let (receiver_bounds, desired_width, desired_height) = receiver_monitor
            .map_or((monitors[source_monitor].rcWork, 640, 360), |bounds| {
                (bounds, width, height)
            });
        let receiver_width = (receiver_bounds.right - receiver_bounds.left).min(desired_width);
        let receiver_height = (receiver_bounds.bottom - receiver_bounds.top).min(desired_height);

        let source = AnimatedSource::start(bounds, width, height, period)?;
        let receiver = Window::new(
            register_window_class()?,
            w!("MRD loopback render target"),
            receiver_bounds.right - receiver_width,
            receiver_bounds.bottom - receiver_height,
            receiver_width,
            receiver_height,
        )?;
        let (receiver_width, receiver_height) = receiver.client_size()?;

        Ok(Self {
            source,
            source_monitor_origin: (bounds.left, bounds.top),
            receiver,
            render_monitor_origin: (render_monitor_bounds.left, render_monitor_bounds.top),
            receiver_size: (receiver_width as u32, receiver_height as u32),
            _dpi: dpi,
        })
    }

    pub fn source_hwnd(&self) -> isize {
        self.source.hwnd
    }

    pub fn source_monitor_origin(&self) -> (i32, i32) {
        self.source_monitor_origin
    }

    pub fn render_hwnd(&self) -> isize {
        self.receiver.hwnd.0 as isize
    }

    pub fn render_monitor_origin(&self) -> (i32, i32) {
        self.render_monitor_origin
    }

    pub fn render_size(&self) -> (u32, u32) {
        self.receiver_size
    }

    pub fn source_frames_drawn(&self) -> u64 {
        self.source.frames_drawn.load(Ordering::Relaxed)
    }

    pub fn compact_source_used(&self) -> bool {
        self.source.compact
    }

    pub fn pump_messages(&self) -> Result<()> {
        pump_messages();
        if !unsafe { IsWindow(Some(self.receiver.hwnd)) }.as_bool() {
            bail!("loopback receiver window was closed");
        }
        match self.source.events.try_recv() {
            Ok(result) => result.map(|_| ()),
            Err(TryRecvError::Empty) => Ok(()),
            Err(TryRecvError::Disconnected) => bail!("loopback source animation ended"),
        }
    }
}

struct AnimatedSource {
    hwnd: isize,
    compact: bool,
    stop: Arc<AtomicBool>,
    frames_drawn: Arc<AtomicU64>,
    events: Receiver<Result<isize>>,
    worker: Option<JoinHandle<()>>,
}

impl AnimatedSource {
    fn start(bounds: RECT, width: i32, height: i32, period: Duration) -> Result<Self> {
        let compact = width % TILE_COLUMNS == 0
            && height % TILE_ROWS == 0
            && env::var_os("MRD_WINDOWS_LOOPBACK_COMPACT_SOURCE").is_some_and(|value| value == "1");
        let (notifications, events) = mpsc::channel();
        let mut source = Self {
            hwnd: 0,
            compact,
            stop: Arc::new(AtomicBool::new(false)),
            frames_drawn: Arc::new(AtomicU64::new(0)),
            events,
            worker: None,
        };
        let stop = Arc::clone(&source.stop);
        let frames_drawn = Arc::clone(&source.frames_drawn);
        source.worker = Some(
            thread::Builder::new()
                .name("mrd-bench-wgc-source".into())
                .spawn(move || {
                    if let Err(error) = animate_window(
                        bounds,
                        (width, height),
                        period,
                        compact,
                        &stop,
                        &frames_drawn,
                        &notifications,
                    ) {
                        let _ = notifications.send(Err(error));
                    }
                })
                .context("start loopback source thread")?,
        );
        source.hwnd = source
            .events
            .recv_timeout(Duration::from_secs(5))
            .context("wait for loopback source window")??;
        Ok(source)
    }
}

impl Drop for AnimatedSource {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn animate_window(
    bounds: RECT,
    (width, height): (i32, i32),
    period: Duration,
    compact: bool,
    stop: &AtomicBool,
    frames_drawn: &AtomicU64,
    notifications: &Sender<Result<isize>>,
) -> Result<()> {
    let _dpi = ThreadDpi::set()?;
    let window = Window::new(
        register_window_class()?,
        w!("MRD loopback capture source"),
        bounds.left + (bounds.right - bounds.left - width) / 2,
        bounds.top + (bounds.bottom - bounds.top - height) / 2,
        width,
        height,
    )?;
    if window.client_size()? != (width, height) {
        bail!("source window client area differs from requested {width}x{height}");
    }
    unsafe {
        SetWindowPos(
            window.hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        )
    }
    .context("keep the animated source above unrelated desktop windows")?;

    let back_buffer = SourceBackBuffer::new(&window, width, height, compact)?;
    pump_messages();
    back_buffer.draw(0)?;
    frames_drawn.store(1, Ordering::Relaxed);
    if notifications.send(Ok(window.hwnd.0 as isize)).is_err() {
        return Ok(());
    }

    let mut frame = 1_u32;
    let mut deadline = Instant::now() + period;
    while !stop.load(Ordering::Relaxed) {
        thread::sleep(deadline.saturating_duration_since(Instant::now()));
        if stop.load(Ordering::Relaxed) {
            break;
        }
        pump_messages();
        back_buffer.draw(frame)?;
        frames_drawn.fetch_add(1, Ordering::Relaxed);
        frame = frame.wrapping_add(1);

        // Keep the scheduled cadence without accumulating bursts after a late draw.
        deadline = (deadline + period).max(Instant::now());
    }
    Ok(())
}

struct ThreadDpi(DPI_AWARENESS_CONTEXT);

impl ThreadDpi {
    fn set() -> Result<Self> {
        let previous =
            unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        if previous.0.is_null() {
            bail!("could not set physical-pixel DPI awareness for loopback windows");
        }
        Ok(Self(previous))
    }
}

impl Drop for ThreadDpi {
    fn drop(&mut self) {
        unsafe { SetThreadDpiAwarenessContext(self.0) };
    }
}

struct Window {
    hwnd: HWND,
}

impl Window {
    fn new(
        instance: HINSTANCE,
        title: PCWSTR,
        left: i32,
        top: i32,
        width: i32,
        height: i32,
    ) -> Result<Self> {
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                WINDOW_CLASS,
                title,
                WS_POPUP,
                left,
                top,
                width,
                height,
                None,
                None,
                Some(instance),
                None,
            )
        }
        .context("create loopback fixture window")?;
        let window = Self { hwnd };
        // A hidden launcher can override the first ShowWindow command using STARTUPINFO.
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            if !IsWindowVisible(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
            if !IsWindowVisible(hwnd).as_bool() {
                bail!("loopback fixture window could not be shown");
            }
        }
        Ok(window)
    }

    fn client_size(&self) -> Result<(i32, i32)> {
        let mut client = RECT::default();
        unsafe { GetClientRect(self.hwnd, &mut client) }.context("query fixture client area")?;
        Ok((client.right - client.left, client.bottom - client.top))
    }
}

// Publish each finished frame to the window in one GDI operation.
struct SourceBackBuffer<'a> {
    window: &'a Window,
    window_dc: HDC,
    memory_dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    width: i32,
    height: i32,
    compact: bool,
}

impl<'a> SourceBackBuffer<'a> {
    fn new(window: &'a Window, width: i32, height: i32, compact: bool) -> Result<Self> {
        let mut source = Self {
            window,
            window_dc: unsafe { GetDC(Some(window.hwnd)) },
            memory_dc: HDC::default(),
            bitmap: HBITMAP::default(),
            previous: HGDIOBJ::default(),
            width,
            height,
            compact,
        };
        if source.window_dc.is_invalid() {
            bail!("could not get source window drawing context");
        }
        if compact {
            if unsafe { SetStretchBltMode(source.window_dc, COLORONCOLOR) } == 0 {
                bail!("could not set color-preserving GDI source stretch mode");
            }
            return Ok(source);
        }
        source.memory_dc = unsafe { CreateCompatibleDC(Some(source.window_dc)) };
        if source.memory_dc.is_invalid() {
            bail!("could not create source back-buffer drawing context");
        }
        source.bitmap = unsafe { CreateCompatibleBitmap(source.window_dc, width, height) };
        if source.bitmap.is_invalid() {
            bail!("could not create source back-buffer bitmap");
        }
        source.previous = unsafe { SelectObject(source.memory_dc, source.bitmap.into()) };
        if source.previous.is_invalid() {
            bail!("could not attach source back-buffer bitmap");
        }
        Ok(source)
    }

    fn draw(&self, frame: u32) -> Result<()> {
        if !unsafe { IsWindow(Some(self.window.hwnd)) }.as_bool() {
            bail!("loopback source window was closed");
        }
        if self.compact {
            draw_compact_pattern(self.window_dc, self.width, self.height, frame)?;
        } else {
            draw_pattern(self.memory_dc, self.width, self.height, frame)?;
            unsafe {
                BitBlt(
                    self.window_dc,
                    0,
                    0,
                    self.width,
                    self.height,
                    Some(self.memory_dc),
                    0,
                    0,
                    SRCCOPY,
                )
            }
            .context("publish source back buffer")?;
        }
        unsafe { GdiFlush() }.ok().context("flush source drawing")
    }
}

impl Drop for SourceBackBuffer<'_> {
    fn drop(&mut self) {
        unsafe {
            if !self.previous.is_invalid() {
                let _ = SelectObject(self.memory_dc, self.previous);
            }
            if !self.bitmap.is_invalid() {
                let _ = DeleteObject(self.bitmap.into());
            }
            if !self.memory_dc.is_invalid() {
                let _ = DeleteDC(self.memory_dc);
            }
            if !self.window_dc.is_invalid() {
                let _ = ReleaseDC(Some(self.window.hwnd), self.window_dc);
            }
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        let _ = unsafe { DestroyWindow(self.hwnd) };
    }
}

fn register_window_class() -> Result<HINSTANCE> {
    unsafe extern "system" fn window_proc(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
    }

    let instance = HINSTANCE(unsafe { GetModuleHandleW(None) }?.0);
    let class = WNDCLASSW {
        hInstance: instance,
        lpfnWndProc: Some(window_proc),
        lpszClassName: WINDOW_CLASS,
        hbrBackground: HBRUSH(unsafe { GetStockObject(BLACK_BRUSH) }.0),
        ..Default::default()
    };
    if unsafe { RegisterClassW(&class) } == 0 {
        let error = unsafe { GetLastError() };
        if error != ERROR_CLASS_ALREADY_EXISTS {
            bail!("could not register loopback window class: {error:?}");
        }
    }
    Ok(instance)
}

fn monitor_layout() -> Result<Vec<MONITORINFO>> {
    unsafe extern "system" fn collect(
        monitor: HMONITOR,
        _dc: HDC,
        _rect: *mut RECT,
        data: LPARAM,
    ) -> BOOL {
        let monitors = unsafe { &mut *(data.0 as *mut Vec<MONITORINFO>) };
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
            monitors.push(info);
        }
        true.into()
    }

    let mut monitors: Vec<MONITORINFO> = Vec::new();
    let data = LPARAM((&mut monitors as *mut Vec<MONITORINFO>) as isize);
    unsafe { EnumDisplayMonitors(None, None, Some(collect), data) }
        .ok()
        .context("enumerate fixture monitors")?;
    monitors.sort_by_key(|monitor| monitor.dwFlags & MONITORINFOF_PRIMARY == 0);
    Ok(monitors)
}

fn pump_messages() {
    let mut message = MSG::default();
    for _ in 0..64 {
        if !unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
            break;
        }
        unsafe {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

fn draw_pattern(dc: HDC, width: i32, height: i32, frame: u32) -> Result<()> {
    let brush = HBRUSH(unsafe { GetStockObject(DC_BRUSH) }.0);
    for row in 0..TILE_ROWS {
        for col in 0..TILE_COLUMNS {
            let tile = (row * TILE_COLUMNS + col) as u32;
            let rect = RECT {
                left: col * width / TILE_COLUMNS,
                top: row * height / TILE_ROWS,
                right: (col + 1) * width / TILE_COLUMNS,
                bottom: (row + 1) * height / TILE_ROWS,
            };
            unsafe { SetDCBrushColor(dc, tile_color(frame, tile)) };
            if unsafe { FillRect(dc, &rect, brush) } == 0 {
                bail!("could not draw the loopback source pattern");
            }
        }
    }
    Ok(())
}

fn tile_color(frame: u32, tile: u32) -> COLORREF {
    let tone = tile.wrapping_mul(0x0019_639D);
    let motion = frame.wrapping_mul(0x0003_0B07).rotate_left(tile % 7);
    COLORREF((tone ^ motion) & 0x00FF_FFFF)
}

fn draw_compact_pattern(dc: HDC, width: i32, height: i32, frame: u32) -> Result<()> {
    let pixels: [u32; (TILE_COLUMNS * TILE_ROWS) as usize] =
        // COLORREF stores bytes R G B 0. A 32-bit BI_RGB DIB uses B G R 0.
        std::array::from_fn(|tile| tile_color(frame, tile as u32).0.swap_bytes() >> 8);
    let bitmap = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: TILE_COLUMNS,
            biHeight: -TILE_ROWS,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let lines = unsafe {
        StretchDIBits(
            dc,
            0,
            0,
            width,
            height,
            0,
            0,
            TILE_COLUMNS,
            TILE_ROWS,
            Some(pixels.as_ptr().cast()),
            &bitmap,
            DIB_RGB_COLORS,
            SRCCOPY,
        )
    };
    if lines <= 0 {
        bail!("could not publish compact source bitmap");
    }
    Ok(())
}
