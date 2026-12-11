#[cfg(any(test, target_os = "macos"))]
use super::media_frame_preparation::even_dimension;
#[cfg(target_os = "macos")]
use super::media_frame_preparation::h264_target_dimensions;
#[cfg(windows)]
use super::media_frame_preparation::window_h264_capture_dimensions;
#[cfg(test)]
use super::now_ms;
#[cfg(target_os = "macos")]
use super::{
    lan_capture_pump_drives_sender, lan_capture_pump_enabled, lan_capture_pump_repeat_latest,
    macos_capture_pump_repeat_grace_timeout, now_us, LAN_CAPTURE_PUMP_ERROR_BACKOFF,
    LAN_CAPTURE_PUMP_QUEUE_CAPACITY, LAN_CAPTURE_PUMP_WAIT_TIMEOUT,
};
#[cfg(windows)]
use super::{
    parse_windows_window_source_id, windows_lan_capture_backend,
    windows_lan_capture_backend_for_profile, windows_lan_nvenc_h264_available,
    WindowsLanCaptureBackend,
};
use crate::app_state::AppState;
#[cfg(any(not(test), windows, target_os = "macos"))]
use anyhow::Context;
use anyhow::Result;
#[cfg(any(windows, target_os = "macos"))]
use mrd_capture_api::capture_api;
#[cfg(windows)]
use mrd_capture_api::WindowsSource;
#[cfg(test)]
use mrd_ipc::CaptureSource;
use mrd_ipc::CaptureSourceSelection;
use mrd_ipc::MediaProfile;
use mrd_kernel::BackendSource;
use mrd_pipeline_core::CapturedFrame;
#[cfg(test)]
use mrd_pipeline_core::{FrameCapture, FramePixelFormat};
use mrd_proto::SessionId;
#[cfg(target_os = "macos")]
use std::collections::VecDeque;
#[cfg(target_os = "macos")]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
#[cfg(target_os = "macos")]
use std::sync::Condvar as StdCondvar;
#[cfg(target_os = "macos")]
use std::sync::Mutex as StdMutex;
#[cfg(target_os = "macos")]
use std::thread;
#[cfg(target_os = "macos")]
use std::time::Duration;
#[cfg(target_os = "macos")]
use std::time::Instant as StdInstant;

pub(crate) enum LanFrameCapture {
    #[cfg(windows)]
    Windows(Box<dyn mrd_capture_api::WindowsCapture>),
    #[cfg(target_os = "macos")]
    Macos(Box<dyn mrd_capture_api::MacosCapture>),
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    Direct(Box<dyn mrd_pipeline_core::FrameCapture + Send>),
    #[cfg(test)]
    Synthetic(SyntheticFrameCapture),
}

impl LanFrameCapture {
    pub(crate) fn capture_frame(&mut self) -> Result<CapturedFrame> {
        let frame = match self {
            #[cfg(windows)]
            LanFrameCapture::Windows(capture) => capture.capture_frame(),
            #[cfg(target_os = "macos")]
            LanFrameCapture::Macos(capture) => capture.capture_frame(),
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            LanFrameCapture::Direct(capture) => capture.capture_frame(),
            #[cfg(test)]
            LanFrameCapture::Synthetic(capture) => capture.capture_frame(),
            #[cfg(not(any(windows, target_os = "macos", target_os = "linux", test)))]
            _ => anyhow::bail!("Frame capture not supported on this platform"),
        }?;
        Ok(frame)
    }
}

pub(super) enum LanSenderFrameCapture {
    Direct(LanFrameCapture),
    #[cfg(target_os = "macos")]
    Pumped(MacosPumpedLanFrameCapture),
}

pub(super) struct LanCapturedSenderFrame {
    pub(super) frame: CapturedFrame,
    pub(super) repeated_latest_frame: bool,
}

impl LanSenderFrameCapture {
    pub(super) fn new(
        capture: LanFrameCapture,
        _profile: &MediaProfile,
        _source_id: &str,
    ) -> Result<Self> {
        #[cfg(target_os = "macos")]
        {
            if matches!(capture, LanFrameCapture::Macos(_))
                && !_source_id.starts_with("macos:application:")
                && lan_capture_pump_enabled()
            {
                return Ok(Self::Pumped(MacosPumpedLanFrameCapture::new(
                    capture,
                    macos_capture_pump_repeat_grace_timeout(_profile),
                )?));
            }
        }

        Ok(Self::Direct(capture))
    }

    pub(super) fn capture_frame(&mut self) -> Result<LanCapturedSenderFrame> {
        match self {
            Self::Direct(capture) => Ok(LanCapturedSenderFrame {
                frame: capture.capture_frame()?,
                repeated_latest_frame: false,
            }),
            #[cfg(target_os = "macos")]
            Self::Pumped(capture) => capture.capture_frame(),
        }
    }

    pub(super) fn drives_sender_pacing(&self) -> bool {
        match self {
            Self::Direct(_) => false,
            #[cfg(target_os = "macos")]
            Self::Pumped(_) => lan_capture_pump_drives_sender(),
        }
    }

    pub(super) fn repeats_latest_frame(&self) -> bool {
        match self {
            Self::Direct(_) => false,
            #[cfg(target_os = "macos")]
            Self::Pumped(_) => lan_capture_pump_repeat_latest(),
        }
    }
}

#[cfg(target_os = "macos")]
pub(super) struct MacosPumpedLanFrameCapture {
    pub(super) shared: Arc<(StdMutex<MacosPumpedLanFrameState>, StdCondvar)>,
    pub(super) stop: Arc<AtomicBool>,
    pub(super) worker: Option<thread::JoinHandle<()>>,
    pub(super) repeat_grace_timeout: Duration,
}

#[cfg(target_os = "macos")]
#[derive(Debug)]
pub(super) struct MacosPumpedLanFrameState {
    pub(super) frames: VecDeque<CapturedFrame>,
    pub(super) latest_frame: Option<CapturedFrame>,
    pub(super) sequence: u64,
    pub(super) error: Option<String>,
}

#[cfg(target_os = "macos")]
impl MacosPumpedLanFrameCapture {
    fn new(mut capture: LanFrameCapture, repeat_grace_timeout: Duration) -> Result<Self> {
        let shared = Arc::new((
            StdMutex::new(MacosPumpedLanFrameState {
                frames: VecDeque::new(),
                latest_frame: None,
                sequence: 0,
                error: None,
            }),
            StdCondvar::new(),
        ));
        let stop = Arc::new(AtomicBool::new(false));
        let worker_shared = shared.clone();
        let worker_stop = stop.clone();
        let worker = thread::Builder::new()
            .name("mrd-lan-capture-pump".to_string())
            .spawn(move || {
                while !worker_stop.load(Ordering::Relaxed) {
                    match capture.capture_frame() {
                        Ok(frame) => {
                            let (lock, cvar) = &*worker_shared;
                            if let Ok(mut state) = lock.lock() {
                                while state.frames.len() >= LAN_CAPTURE_PUMP_QUEUE_CAPACITY {
                                    state.frames.pop_front();
                                }
                                state.latest_frame = Some(frame.clone());
                                state.frames.push_back(frame);
                                state.sequence = state.sequence.wrapping_add(1).max(1);
                                state.error = None;
                                cvar.notify_all();
                            }
                        }
                        Err(error) => {
                            let (lock, cvar) = &*worker_shared;
                            if let Ok(mut state) = lock.lock() {
                                state.error = Some(format!("{error:#}"));
                                cvar.notify_all();
                            }
                            thread::sleep(LAN_CAPTURE_PUMP_ERROR_BACKOFF);
                        }
                    }
                }
            })
            .context("failed to start macOS LAN capture pump")?;

        Ok(Self {
            shared,
            stop,
            worker: Some(worker),
            repeat_grace_timeout,
        })
    }

    pub(super) fn capture_frame(&mut self) -> Result<LanCapturedSenderFrame> {
        let deadline = StdInstant::now() + LAN_CAPTURE_PUMP_WAIT_TIMEOUT;
        let (lock, cvar) = &*self.shared;
        let mut state = lock
            .lock()
            .map_err(|_| anyhow::anyhow!("macOS LAN capture pump state poisoned"))?;
        let mut waited_for_repeat_grace = false;

        loop {
            if let Some(frame) = state.frames.pop_back() {
                state.frames.clear();
                return Ok(LanCapturedSenderFrame {
                    frame,
                    repeated_latest_frame: false,
                });
            }

            if let Some(error) = state.error.take() {
                anyhow::bail!("macOS LAN capture pump failed: {error}");
            }

            if lan_capture_pump_repeat_latest() {
                if state.latest_frame.is_some()
                    && !waited_for_repeat_grace
                    && !self.repeat_grace_timeout.is_zero()
                {
                    let now = StdInstant::now();
                    if now < deadline {
                        let wait = self
                            .repeat_grace_timeout
                            .min(deadline.saturating_duration_since(now));
                        let (guard, _) = cvar.wait_timeout(state, wait).map_err(|_| {
                            anyhow::anyhow!("macOS LAN capture pump state poisoned")
                        })?;
                        state = guard;
                        waited_for_repeat_grace = true;
                        continue;
                    }
                }

                if let Some(frame) = state.latest_frame.as_ref() {
                    let mut repeated = frame.clone();
                    repeated.timestamp_us = now_us();
                    return Ok(LanCapturedSenderFrame {
                        frame: repeated,
                        repeated_latest_frame: true,
                    });
                }
            }

            let now = StdInstant::now();
            if now >= deadline {
                anyhow::bail!("macOS LAN capture pump timed out waiting for a captured frame");
            }

            let wait = deadline.saturating_duration_since(now);
            let (guard, _) = cvar
                .wait_timeout(state, wait)
                .map_err(|_| anyhow::anyhow!("macOS LAN capture pump state poisoned"))?;
            state = guard;
        }
    }
}

#[cfg(target_os = "macos")]
impl Drop for MacosPumpedLanFrameCapture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.shared.1.notify_all();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
#[derive(Debug)]
pub(crate) struct SyntheticFrameCapture {
    width: usize,
    height: usize,
    frame_index: u64,
}

#[cfg(test)]
impl SyntheticFrameCapture {
    fn new(profile: &MediaProfile) -> Self {
        let width = even_dimension(profile.width as usize).clamp(2, 640);
        let height = even_dimension(profile.height as usize).clamp(2, 360);
        Self {
            width,
            height,
            frame_index: 0,
        }
    }
}

#[cfg(test)]
impl mrd_pipeline_core::FrameCapture for SyntheticFrameCapture {
    fn capture_frame(&mut self) -> Result<CapturedFrame, mrd_pipeline_core::PipelineError> {
        let mut rgb = vec![0_u8; self.width * self.height * 3];
        for y in 0..self.height {
            for x in 0..self.width {
                let index = (y * self.width + x) * 3;
                rgb[index] = ((x + self.frame_index as usize * 3) % 256) as u8;
                rgb[index + 1] = ((y + self.frame_index as usize * 5) % 256) as u8;
                rgb[index + 2] = (((x ^ y) + self.frame_index as usize * 7) % 256) as u8;
            }
        }
        self.frame_index = self.frame_index.wrapping_add(1);
        Ok(CapturedFrame::from_cpu(
            self.width,
            self.height,
            FramePixelFormat::Rgb24,
            now_ms().saturating_mul(1_000),
            rgb,
        ))
    }
}

#[cfg(test)]
pub(super) const TEST_SYNTHETIC_CAPTURE_SOURCE_ID: &str = "test:synthetic";

#[cfg(test)]
pub(super) fn synthetic_capture_source() -> CaptureSource {
    CaptureSource {
        id: TEST_SYNTHETIC_CAPTURE_SOURCE_ID.to_string(),
        platform: "test".to_string(),
        source_kind: "display".to_string(),
        title: "Synthetic desktop frame source".to_string(),
        class_name: "SyntheticCapture".to_string(),
        width: 640,
        height: 360,
        process_id: 0,
        app_name: Some("mrd-service test source".to_string()),
        bundle_identifier: None,
        preview_data_url: None,
        preview_width: None,
        preview_height: None,
    }
}

pub(crate) async fn selected_capture_source_id(
    app_state: &Arc<AppState>,
    session_id: &SessionId,
) -> Result<String> {
    if let Some(selection) = consented_application_selection(app_state, session_id).await {
        let source_id = selection.source.id.clone();
        let mut sources = app_state.capture_sources.lock().await;
        if sources.get(session_id).as_ref().map(|s| &s.source.id) != Some(&source_id) {
            sources.set(session_id.clone(), selection);
        }
        return Ok(source_id);
    }
    if let Some(selection) = app_state.capture_sources.lock().await.get(session_id) {
        return Ok(selection.source.id);
    }

    #[cfg(test)]
    {
        Ok(TEST_SYNTHETIC_CAPTURE_SOURCE_ID.to_string())
    }

    #[cfg(not(test))]
    {
        let source = crate::capture_source::default_capture_source_for(&app_state.backends, false)
            .context("no default capture source is available for LAN media sender")?;
        app_state.capture_sources.lock().await.set(
            session_id.clone(),
            CaptureSourceSelection {
                session_id: session_id.clone(),
                source: source.clone(),
                status: "selected".to_string(),
                reason: Some("default fullscreen capture source".to_string()),
            },
        );
        Ok(source.id)
    }
}

pub(super) async fn consented_application_selection(
    app_state: &AppState,
    session_id: &SessionId,
) -> Option<CaptureSourceSelection> {
    let source = app_state
        .session_authorizations
        .application_view(session_id)
        .await?;
    Some(CaptureSourceSelection {
        session_id: session_id.clone(),
        source,
        status: "selected".into(),
        reason: Some("local application-only consent".into()),
    })
}

pub(super) async fn create_lan_frame_capture(
    _backends: &BackendSource,
    source_id: &str,
    _profile: &MediaProfile,
) -> Result<LanFrameCapture> {
    #[cfg(test)]
    if source_id == TEST_SYNTHETIC_CAPTURE_SOURCE_ID {
        return Ok(LanFrameCapture::Synthetic(SyntheticFrameCapture::new(
            _profile,
        )));
    }

    #[cfg(windows)]
    {
        create_windows_lan_frame_capture(_backends, source_id, _profile)
    }

    #[cfg(target_os = "macos")]
    {
        if crate::capture_source::is_test_synthetic_cv_capture_source_id(source_id)
            && (cfg!(test) || crate::capture_source::test_synthetic_cv_capture_enabled())
        {
            let width = even_dimension(_profile.width as usize).max(2);
            let height = even_dimension(_profile.height as usize).max(2);
            return Ok(LanFrameCapture::Direct((capture_api(_backends)?
                .open_synthetic_cv)(
                width, height
            )?));
        }
        return create_macos_lan_frame_capture(_backends, source_id, _profile);
    }

    #[cfg(target_os = "linux")]
    {
        return Ok(LanFrameCapture::Direct(
            crate::capture_source::create_frame_capture_async(_backends, source_id).await?,
        ));
    }

    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        anyhow::bail!(
            "remote desktop capture is currently only available on Windows, macOS, and Linux"
        )
    }
}

/// Build a CPU-backed capture path for software encoders. This deliberately
/// bypasses platform shared-texture selection used by the LAN hardware path.
pub(crate) async fn create_software_frame_capture(
    _backends: &BackendSource,
    source_id: &str,
    profile: &MediaProfile,
) -> Result<LanFrameCapture> {
    #[cfg(windows)]
    {
        let _ = profile;
        create_windows_lan_winrt_capture(_backends, source_id)
    }

    #[cfg(target_os = "macos")]
    {
        let mut capture = create_macos_lan_frame_capture(_backends, source_id, profile)?;
        if let LanFrameCapture::Macos(capture) = &mut capture {
            capture.force_cpu_output();
        }
        Ok(capture)
    }

    #[cfg(target_os = "linux")]
    {
        let _ = profile;
        Ok(LanFrameCapture::Direct(
            crate::capture_source::create_frame_capture_async(_backends, source_id).await?,
        ))
    }

    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        let _ = (source_id, profile);
        anyhow::bail!(
            "remote desktop capture is currently only available on Windows, macOS, and Linux"
        )
    }
}

#[cfg(target_os = "macos")]
fn create_macos_lan_frame_capture(
    backends: &BackendSource,
    source_id: &str,
    profile: &MediaProfile,
) -> Result<LanFrameCapture> {
    let mut capture = crate::capture_source::create_frame_capture(backends, source_id)?;
    let (width, height) = capture.dimensions();
    let (target_width, target_height) = h264_target_dimensions(width, height, profile);
    capture.set_target_dimensions(target_width, target_height);
    if std::env::var("MRD_MACOS_CAPTURE_FPS").is_err() {
        capture.set_target_fps(macos_lan_capture_stream_fps(profile));
    }
    Ok(LanFrameCapture::Macos(capture))
}

#[cfg(target_os = "macos")]
pub(super) fn macos_lan_capture_stream_fps(profile: &MediaProfile) -> u32 {
    let requested_fps = if lan_capture_pump_enabled() && lan_capture_pump_drives_sender() {
        profile.fps.max(1)
    } else {
        profile.fps.max(1).saturating_mul(2)
    };
    requested_fps.clamp(1, 240)
}

#[cfg(windows)]
fn create_windows_lan_frame_capture(
    backends: &BackendSource,
    source_id: &str,
    profile: &MediaProfile,
) -> Result<LanFrameCapture> {
    let nvenc_h264_available = windows_lan_nvenc_h264_available();
    let api = capture_api(backends)?;
    match windows_lan_capture_backend(source_id, nvenc_h264_available) {
        WindowsLanCaptureBackend::DxgiShared => {
            let device_name = crate::display_mode::display_device_name_for_source_id(source_id)
                .with_context(|| format!("failed to resolve Windows display for {source_id}"))?;
            let mut capture =
                (api.open)(WindowsSource::DxgiDisplay(&device_name)).with_context(|| {
                    format!("failed to create DXGI shared capture for {source_id} ({device_name})")
                })?;
            if windows_lan_capture_backend_for_profile(
                source_id,
                capture.width(),
                capture.height(),
                profile,
                nvenc_h264_available,
            ) != WindowsLanCaptureBackend::DxgiShared
            {
                return create_windows_lan_winrt_capture(backends, source_id);
            }
            capture.set_target_dimensions(profile.width as usize, profile.height as usize);
            Ok(LanFrameCapture::Windows(capture))
        }
        WindowsLanCaptureBackend::WinrtWindowShared => {
            let hwnd = parse_windows_window_source_id(source_id)?;
            let mut capture = (api.open)(WindowsSource::WindowShared(hwnd)).with_context(|| {
                format!("failed to create WinRT shared window capture for {source_id}")
            })?;
            if windows_lan_capture_backend_for_profile(
                source_id,
                capture.width(),
                capture.height(),
                profile,
                nvenc_h264_available,
            ) != WindowsLanCaptureBackend::WinrtWindowShared
            {
                return create_windows_lan_winrt_capture(backends, source_id);
            }
            let (target_width, target_height) =
                window_h264_capture_dimensions(profile.width as usize, profile.height as usize);
            capture.set_target_dimensions(target_width, target_height);
            capture.start().with_context(|| {
                    format!(
                        "failed to start WinRT shared window capture for {source_id} (WinrtWindowShared, hwnd=0x{hwnd:x})"
                    )
                })?;
            Ok(LanFrameCapture::Windows(capture))
        }
        WindowsLanCaptureBackend::Winrt => create_windows_lan_winrt_capture(backends, source_id),
    }
}

#[cfg(windows)]
fn create_windows_lan_winrt_capture(
    backends: &BackendSource,
    source_id: &str,
) -> Result<LanFrameCapture> {
    Ok(LanFrameCapture::Windows(
        crate::capture_source::create_frame_capture(backends, source_id)?,
    ))
}

pub(super) fn capture_source_kind_from_id(source_id: &str) -> Option<String> {
    source_id
        .trim()
        .split(':')
        .nth(1)
        .filter(|kind| !kind.is_empty())
        .map(|kind| kind.replace('-', "_"))
}
