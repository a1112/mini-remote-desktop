//! Service-owned WAN media tasks backed by the authenticated transport mux.

use super::{
    media::{
        ipc_media_profile, WanMediaActivationError, WanMediaActivationReceipt, WanMediaAuthority,
        WanMediaReadyEvidence, WanMediaReadySender,
    },
    model::WanSessionFailure,
};
use crate::wan_diagnostics::{
    TargetInstallCode as DiagnosticCode, TargetInstallDiagnostic,
    TargetInstallStage as DiagnosticStage, WanMediaFailureContext,
};
use crate::{
    app_state::{AppState, WanMediaRuntimeRole},
    lan_discovery::{
        create_software_frame_capture, decoded_frame_format_stage, decoded_frame_pixel_format,
        prepare_exact_frame_for_h264 as prepare_frame_for_h264, selected_capture_source_id,
        LanFrameCapture,
    },
};
use mrd_application::ports::{
    TransportEnvelope, TransportLane, TransportMuxPort, TransportSendOutcome, VideoEnvelopeMetadata,
};
use mrd_ipc::{MediaProfile, MediaProfileNegotiation};
#[cfg(test)]
use mrd_kernel::BackendDecoder;
#[cfg(test)]
use mrd_kernel::BackendEncoder;
use mrd_pipeline_core::CapturedFrame;
#[cfg(any(test, debug_assertions))]
use mrd_pipeline_core::FramePixelFormat;
#[cfg(test)]
use mrd_pipeline_core::{VideoDecoder, VideoEncoder};
use mrd_proto::SessionId;
use std::{sync::Arc, time::Duration};

const DEFAULT_WAN_MEDIA_WIDTH: u32 = 1280;
const DEFAULT_WAN_MEDIA_HEIGHT: u32 = 720;
const DEFAULT_WAN_MEDIA_FPS: u32 = 30;
const DEFAULT_WAN_MEDIA_BITRATE_MBPS: u32 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WanMediaRuntimeError {
    Capture,
    Codec,
    Transport,
    Evidence,
}

enum WanFrameCapture {
    Platform(Box<LanFrameCapture>),
    #[cfg(any(test, debug_assertions))]
    Synthetic(SyntheticWanFrameCapture),
}

impl WanFrameCapture {
    fn capture_frame(&mut self) -> Result<CapturedFrame, WanMediaRuntimeError> {
        match self {
            Self::Platform(capture) => capture
                .capture_frame()
                .map_err(|_| WanMediaRuntimeError::Capture),
            #[cfg(any(test, debug_assertions))]
            Self::Synthetic(capture) => Ok(capture.capture_frame()),
        }
    }
}

#[cfg(any(test, debug_assertions))]
struct SyntheticWanFrameCapture {
    width: usize,
    height: usize,
    frame_index: u64,
}

#[cfg(any(test, debug_assertions))]
impl SyntheticWanFrameCapture {
    fn new(profile: &MediaProfile) -> Self {
        Self {
            width: profile.width as usize,
            height: profile.height as usize,
            frame_index: 0,
        }
    }

    fn capture_frame(&mut self) -> CapturedFrame {
        let shade = 0x40_u8.wrapping_add(self.frame_index as u8);
        self.frame_index = self.frame_index.wrapping_add(1);
        CapturedFrame::from_cpu(
            self.width,
            self.height,
            FramePixelFormat::Rgb24,
            now_unix_us(),
            vec![shade; self.width.saturating_mul(self.height).saturating_mul(3)],
        )
    }
}

pub(crate) async fn start_target_runtime(
    app_state: Arc<AppState>,
    authority: WanMediaAuthority,
    mux: Arc<dyn TransportMuxPort>,
    test_synthetic_capture: bool,
    failure_context: WanMediaFailureContext,
    owned_cancellation: Option<tokio::sync::watch::Receiver<bool>>,
) -> Result<WanMediaActivationReceipt, WanMediaActivationError> {
    let profile =
        install_runtime_metadata(&app_state, &authority, WanMediaRuntimeRole::TargetSender)
            .await
            .map_err(|error| {
                failure_context.record(TargetInstallDiagnostic::new(
                    DiagnosticStage::TargetMediaMetadata,
                    DiagnosticCode::GuardRejected,
                ));
                error
            })?;
    let session_id = authority.session_id().clone();
    let (receipt, ready) = WanMediaActivationReceipt::pending();
    let task_app_state = Arc::clone(&app_state);
    let task_session_id = session_id.clone();
    let task = tokio::spawn(async move {
        let task_id = tokio::task::id();
        let mut ready = Some(ready);
        let result = run_target_runtime(
            Arc::clone(&task_app_state),
            authority,
            profile,
            mux,
            test_synthetic_capture,
            &mut ready,
            &failure_context,
        )
        .await;
        if let Err(error) = result {
            failure_context.record(runtime_failure_diagnostic(error));
        }
        #[cfg(windows)]
        task_app_state
            .console_capture
            .stop(&task_app_state, &task_session_id)
            .await;
        let became_ready = ready.is_none();
        if result.is_err() {
            send_startup_failure(&mut ready);
        }
        task_app_state
            .media_tasks
            .lock()
            .await
            .forget_task(&task_session_id, task_id);
        if result.is_err() && became_ready {
            let diagnostic = failure_context
                .first()
                .unwrap_or_else(|| runtime_failure_diagnostic(result.unwrap_err()));
            terminalize_background_failure(
                task_app_state,
                task_session_id,
                owned_cancellation.map(|cancellation| (cancellation, diagnostic)),
            );
        }
    });
    app_state
        .media_tasks
        .lock()
        .await
        .register(session_id, task.abort_handle());
    Ok(receipt)
}

pub(crate) async fn start_controller_runtime(
    app_state: Arc<AppState>,
    authority: WanMediaAuthority,
    mux: Arc<dyn TransportMuxPort>,
) -> Result<WanMediaActivationReceipt, WanMediaActivationError> {
    let profile = install_runtime_metadata(
        &app_state,
        &authority,
        WanMediaRuntimeRole::ControllerReceiver,
    )
    .await?;
    let session_id = authority.session_id().clone();
    let (receipt, ready) = WanMediaActivationReceipt::pending();
    let task_app_state = Arc::clone(&app_state);
    let task_session_id = session_id.clone();
    let task = tokio::spawn(async move {
        let task_id = tokio::task::id();
        let mut ready = Some(ready);
        let result = run_controller_runtime(
            Arc::clone(&task_app_state),
            authority,
            profile,
            mux,
            &mut ready,
        )
        .await;
        let became_ready = ready.is_none();
        if result.is_err() {
            send_startup_failure(&mut ready);
        }
        task_app_state
            .media_tasks
            .lock()
            .await
            .forget_task(&task_session_id, task_id);
        if result.is_err() && became_ready {
            terminalize_background_failure(task_app_state, task_session_id, None);
        }
    });
    app_state
        .media_tasks
        .lock()
        .await
        .register(session_id, task.abort_handle());
    Ok(receipt)
}

async fn install_runtime_metadata(
    app_state: &Arc<AppState>,
    authority: &WanMediaAuthority,
    role: WanMediaRuntimeRole,
) -> Result<MediaProfile, WanMediaActivationError> {
    let profile = authority
        .approved_profile()
        .map(ipc_media_profile)
        .unwrap_or_else(default_wan_media_profile);
    validate_native_profile(&profile)?;

    let inserted = app_state
        .media_pipelines
        .lock()
        .await
        .begin_wan_media_runtime(
            authority.session_id().clone(),
            authority.generation(),
            role,
            1,
        );
    if !inserted {
        return Err(WanMediaActivationError::StartupFailed);
    }

    app_state.media_profiles.lock().await.set(
        authority.session_id().clone(),
        MediaProfileNegotiation {
            requested: profile.clone(),
            selected: profile.clone(),
            status: "accepted".to_owned(),
            reason: None,
            selected_source_id: None,
            selected_width: Some(profile.width),
            selected_height: Some(profile.height),
            downgrade_reason: None,
        },
    );
    let mut pipelines = app_state.media_pipelines.lock().await;
    pipelines.set_active_media_profile(authority.session_id().clone(), &profile);
    Ok(profile)
}

async fn run_target_runtime(
    app_state: Arc<AppState>,
    authority: WanMediaAuthority,
    profile: MediaProfile,
    mux: Arc<dyn TransportMuxPort>,
    test_synthetic_capture: bool,
    ready: &mut Option<WanMediaReadySender>,
    failure_context: &WanMediaFailureContext,
) -> Result<(), WanMediaRuntimeError> {
    #[cfg(not(windows))]
    let _ = failure_context;
    #[cfg(windows)]
    {
        #[cfg(any(test, debug_assertions))]
        let use_agent = !test_synthetic_capture;
        #[cfg(not(any(test, debug_assertions)))]
        let use_agent = true;
        if use_agent {
            return run_console_agent_target(
                &app_state,
                &authority,
                &profile,
                mux,
                ready,
                failure_context,
            )
            .await;
        }
    }
    let mut capture = create_target_capture(
        &app_state,
        authority.session_id(),
        &profile,
        test_synthetic_capture,
    )
    .await?;
    let (backend, mut encoder) =
        crate::lan_discovery::granted_video_encoder(&app_state.backends, &profile)
            .map_err(|_| WanMediaRuntimeError::Codec)?;
    app_state
        .media_pipelines
        .lock()
        .await
        .set_active_encoder(authority.session_id().clone(), backend);
    let mut sequence = 0_u64;
    let frame_period = Duration::from_micros(1_000_000 / u64::from(profile.fps.max(1)));
    let mut pacing = tokio::time::interval(frame_period);
    pacing.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    loop {
        pacing.tick().await;
        let blocking_profile = profile.clone();
        let (next_capture, next_encoder, access_units) = tokio::task::spawn_blocking(move || {
            let result = capture.capture_frame().and_then(|frame| {
                let prepared = prepare_frame_for_h264(frame, &blocking_profile)
                    .map_err(|_| WanMediaRuntimeError::Capture)?;
                encoder
                    .encode(&prepared)
                    .map_err(|_| WanMediaRuntimeError::Codec)
            });
            (capture, encoder, result)
        })
        .await
        .map_err(|_| WanMediaRuntimeError::Capture)?;
        capture = next_capture;
        encoder = next_encoder;
        let access_units = access_units?;
        for access_unit in access_units {
            let actual_codec = match access_unit.codec {
                mrd_pipeline_core::VideoCodec::H264 => "h264",
                mrd_pipeline_core::VideoCodec::Hevc => "hevc",
                mrd_pipeline_core::VideoCodec::Av1 => "av1",
                _ => return Err(WanMediaRuntimeError::Codec),
            };
            if actual_codec != profile.codec {
                return Err(WanMediaRuntimeError::Codec);
            }
            if access_unit.bytes.is_empty() {
                continue;
            }
            sequence = sequence.saturating_add(1);
            let outcome = mux
                .send(TransportEnvelope {
                    session_id: authority.session_id().clone(),
                    lane: TransportLane::Video,
                    sequence,
                    payload: access_unit.bytes,
                    video: Some(VideoEnvelopeMetadata {
                        codec: actual_codec.to_owned(),
                        timestamp_us: access_unit.timestamp_us,
                        keyframe: access_unit.is_keyframe,
                        width: profile.width,
                        height: profile.height,
                    }),
                })
                .await
                .map_err(|_| WanMediaRuntimeError::Transport)?;
            match outcome {
                TransportSendOutcome::Enqueued | TransportSendOutcome::ReplacedStale => {
                    publish_ready(
                        &app_state,
                        &authority,
                        WanMediaRuntimeRole::TargetSender,
                        sequence,
                        ready,
                    )
                    .await?;
                }
                TransportSendOutcome::Backpressured => {
                    app_state
                        .media_pipelines
                        .lock()
                        .await
                        .increment_dropped_frames(authority.session_id().clone(), 1);
                }
                TransportSendOutcome::Closed => return Err(WanMediaRuntimeError::Transport),
            }
        }
    }
}

/// The service transports encoded desktop frames; the approved interactive
/// Agent owns capture and encoding. An empty first-frame queue never enables
/// capture in the privileged resident process.
#[cfg(windows)]
async fn run_console_agent_target(
    app_state: &Arc<AppState>,
    authority: &WanMediaAuthority,
    profile: &MediaProfile,
    mux: Arc<dyn TransportMuxPort>,
    ready: &mut Option<WanMediaReadySender>,
    failure_context: &WanMediaFailureContext,
) -> Result<(), WanMediaRuntimeError> {
    app_state
        .console_capture
        .start(app_state, authority.session_id(), profile)
        .await
        .map_err(|error| {
            failure_context.record(crate::console_capture::capture_failure_diagnostic(&error));
            WanMediaRuntimeError::Capture
        })?;
    app_state
        .media_pipelines
        .lock()
        .await
        .set_active_encoder(authority.session_id().clone(), "session_agent");
    let mut wait = tokio::time::interval(Duration::from_millis(2));
    wait.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        wait.tick().await;
        let units = app_state
            .console_capture
            .drain(app_state, authority.session_id(), 8)
            .await
            .map_err(|error| {
                let mut diagnostic = crate::console_capture::capture_failure_diagnostic(&error);
                diagnostic.stage = DiagnosticStage::TargetMediaCaptureDrain;
                failure_context.record(diagnostic);
                WanMediaRuntimeError::Capture
            })?;
        for unit in units {
            let sequence = unit.sequence;
            let outcome = mux
                .send(TransportEnvelope {
                    session_id: authority.session_id().clone(),
                    lane: TransportLane::Video,
                    sequence,
                    payload: unit.payload,
                    video: Some(VideoEnvelopeMetadata {
                        codec: "h264".to_owned(),
                        timestamp_us: unit.timestamp_us,
                        keyframe: unit.is_keyframe,
                        width: profile.width,
                        height: profile.height,
                    }),
                })
                .await
                .map_err(|_| {
                    failure_context.record(TargetInstallDiagnostic::new(
                        DiagnosticStage::TargetMediaVideoTransport,
                        DiagnosticCode::TransportUnavailable,
                    ));
                    WanMediaRuntimeError::Transport
                })?;
            match outcome {
                TransportSendOutcome::Enqueued | TransportSendOutcome::ReplacedStale => {
                    publish_ready(
                        app_state,
                        authority,
                        WanMediaRuntimeRole::TargetSender,
                        sequence,
                        ready,
                    )
                    .await
                    .map_err(|error| {
                        failure_context.record(TargetInstallDiagnostic::new(
                            DiagnosticStage::TargetMediaReadyEvidence,
                            DiagnosticCode::ReadinessMismatch,
                        ));
                        error
                    })?;
                }
                TransportSendOutcome::Backpressured => {
                    app_state
                        .media_pipelines
                        .lock()
                        .await
                        .increment_dropped_frames(authority.session_id().clone(), 1);
                }
                TransportSendOutcome::Closed => {
                    failure_context.record(TargetInstallDiagnostic::new(
                        DiagnosticStage::TargetMediaVideoTransport,
                        DiagnosticCode::TransportClosed,
                    ));
                    return Err(WanMediaRuntimeError::Transport);
                }
            }
        }
    }
}

async fn run_controller_runtime(
    app_state: Arc<AppState>,
    authority: WanMediaAuthority,
    profile: MediaProfile,
    mux: Arc<dyn TransportMuxPort>,
    ready: &mut Option<WanMediaReadySender>,
) -> Result<(), WanMediaRuntimeError> {
    let (backend, mut decoder) =
        crate::lan_discovery::granted_video_decoder(&app_state.backends, &profile)
            .map_err(|_| WanMediaRuntimeError::Codec)?;
    app_state
        .media_pipelines
        .lock()
        .await
        .set_active_decoder(authority.session_id().clone(), backend);
    let mut last_sequence = None;
    loop {
        let envelope = mux
            .recv(TransportLane::Video)
            .await
            .map_err(|_| WanMediaRuntimeError::Transport)?
            .ok_or(WanMediaRuntimeError::Transport)?;
        if envelope.session_id != *authority.session_id()
            || envelope.lane != TransportLane::Video
            || last_sequence.is_some_and(|previous| envelope.sequence <= previous)
        {
            return Err(WanMediaRuntimeError::Evidence);
        }
        let metadata = envelope.video.ok_or(WanMediaRuntimeError::Evidence)?;
        if metadata.codec != profile.codec
            || metadata.width != profile.width
            || metadata.height != profile.height
        {
            return Err(WanMediaRuntimeError::Evidence);
        }
        last_sequence = Some(envelope.sequence);
        let payload = envelope.payload;
        let (next_decoder, decoded_frames) = tokio::task::spawn_blocking(move || {
            let result = decoder
                .push_access_unit(&payload)
                .map(|()| decoder.drain_decoded_frames())
                .map_err(|_| WanMediaRuntimeError::Codec);
            (decoder, result)
        })
        .await
        .map_err(|_| WanMediaRuntimeError::Codec)?;
        decoder = next_decoder;
        let mut decoded_frames = decoded_frames?;
        if decoded_frames.is_empty() {
            continue;
        }
        if decoded_frames.iter().any(|frame| {
            frame.width != profile.width as usize || frame.height != profile.height as usize
        }) {
            return Err(WanMediaRuntimeError::Evidence);
        }
        for frame in &mut decoded_frames {
            frame.timestamp_us = metadata.timestamp_us;
        }
        for frame in decoded_frames {
            let width = frame.width as u32;
            let height = frame.height as u32;
            let pixel_format = decoded_frame_pixel_format(&frame);
            let format_stage = decoded_frame_format_stage(&frame);
            #[cfg(any(windows, target_os = "macos"))]
            crate::lan_discovery::render_lan_decoded_frame(
                &app_state,
                authority.session_id(),
                frame,
            )
            .await
            .map_err(|_| WanMediaRuntimeError::Transport)?;
            app_state
                .media_pipelines
                .lock()
                .await
                .record_decoded_media_sample(
                    authority.session_id().clone(),
                    &profile,
                    width,
                    height,
                    pixel_format,
                    format_stage,
                );
        }
        publish_ready(
            &app_state,
            &authority,
            WanMediaRuntimeRole::ControllerReceiver,
            envelope.sequence,
            ready,
        )
        .await?;
    }
}

async fn create_target_capture(
    app_state: &Arc<AppState>,
    session_id: &SessionId,
    profile: &MediaProfile,
    test_synthetic_capture: bool,
) -> Result<WanFrameCapture, WanMediaRuntimeError> {
    #[cfg(any(test, debug_assertions))]
    if test_synthetic_capture {
        return Ok(WanFrameCapture::Synthetic(SyntheticWanFrameCapture::new(
            profile,
        )));
    }
    #[cfg(not(any(test, debug_assertions)))]
    let _ = test_synthetic_capture;

    let source_id = selected_capture_source_id(app_state, session_id)
        .await
        .map_err(|_| WanMediaRuntimeError::Capture)?;
    let capture = create_software_frame_capture(&app_state.backends, &source_id, profile)
        .await
        .map(Box::new)
        .map(WanFrameCapture::Platform)
        .map_err(|_| WanMediaRuntimeError::Capture)?;
    #[cfg(target_os = "macos")]
    {
        // Bind pointer geometry only to the source that actually created this
        // capture. Source/profile changes during capture startup invalidate it.
        let mut profiles = app_state.media_profiles.lock().await;
        let sources = app_state.capture_sources.lock().await;
        let selection = sources
            .get(session_id)
            .ok_or(WanMediaRuntimeError::Evidence)?;
        let mut negotiation = profiles
            .get(session_id)
            .ok_or(WanMediaRuntimeError::Evidence)?;
        bind_macos_capture_profile(&mut negotiation, &source_id, &selection.source.id, profile)?;
        profiles.set(session_id.clone(), negotiation);
    }
    Ok(capture)
}

#[cfg(any(target_os = "macos", test))]
fn bind_macos_capture_profile(
    negotiation: &mut MediaProfileNegotiation,
    captured_source_id: &str,
    selected_source_id: &str,
    captured_profile: &MediaProfile,
) -> Result<(), WanMediaRuntimeError> {
    if captured_source_id != selected_source_id || &negotiation.selected != captured_profile {
        return Err(WanMediaRuntimeError::Evidence);
    }
    negotiation.selected_source_id = Some(captured_source_id.to_owned());
    Ok(())
}

async fn publish_ready(
    app_state: &Arc<AppState>,
    authority: &WanMediaAuthority,
    role: WanMediaRuntimeRole,
    sequence: u64,
    ready: &mut Option<WanMediaReadySender>,
) -> Result<(), WanMediaRuntimeError> {
    if ready.is_none() {
        return Ok(());
    }
    if !app_state.media_pipelines.lock().await.mark_wan_media_ready(
        authority.session_id(),
        authority.generation(),
        role,
        sequence,
    ) {
        return Err(WanMediaRuntimeError::Evidence);
    }
    let sender = ready.take().ok_or(WanMediaRuntimeError::Evidence)?;
    sender
        .send(Ok(WanMediaReadyEvidence::from_authority(
            authority, sequence,
        )))
        .map_err(|_| WanMediaRuntimeError::Evidence)
}

fn send_startup_failure(ready: &mut Option<WanMediaReadySender>) {
    if let Some(sender) = ready.take() {
        let _ = sender.send(Err(WanMediaActivationError::StartupFailed));
    }
}

fn runtime_failure_diagnostic(error: WanMediaRuntimeError) -> TargetInstallDiagnostic {
    let (stage, code) = match error {
        WanMediaRuntimeError::Capture | WanMediaRuntimeError::Codec => (
            DiagnosticStage::TargetMediaCaptureDrain,
            DiagnosticCode::GuardRejected,
        ),
        WanMediaRuntimeError::Transport => (
            DiagnosticStage::TargetMediaVideoTransport,
            DiagnosticCode::TransportUnavailable,
        ),
        WanMediaRuntimeError::Evidence => (
            DiagnosticStage::TargetMediaReadyEvidence,
            DiagnosticCode::ReadinessMismatch,
        ),
    };
    TargetInstallDiagnostic::new(stage, code)
}

fn terminalize_background_failure(
    app_state: Arc<AppState>,
    session_id: SessionId,
    diagnostic: Option<(tokio::sync::watch::Receiver<bool>, TargetInstallDiagnostic)>,
) {
    tokio::spawn(async move {
        if let Some((cancellation, diagnostic)) = diagnostic {
            super::service::fail_owned_media_runtime(
                &app_state,
                &session_id,
                &cancellation,
                diagnostic,
            )
            .await;
            return;
        }
        let _ =
            super::service::fail_wan_session(&app_state, &session_id, WanSessionFailure::Transport)
                .await;
    });
}

pub(super) fn validate_native_profile(
    profile: &MediaProfile,
) -> Result<(), WanMediaActivationError> {
    if !matches!(profile.codec.as_str(), "h264" | "hevc" | "av1")
        || profile.bit_depth.is_some_and(|v| v != 8)
        || profile.hdr_enabled == Some(true)
        || profile
            .chroma_subsampling
            .as_deref()
            .is_some_and(|s| s != "4:2:0")
        || profile.pixel_format.as_deref().is_some_and(|s| s != "nv12")
        || profile
            .codec_profile
            .as_deref()
            .is_some_and(|s| match profile.codec.as_str() {
                "h264" => !matches!(s, "baseline" | "main" | "high"),
                _ => s != "main",
            })
        || profile
            .color_pipeline
            .as_deref()
            .is_some_and(|s| s != "sdr8")
        || profile.color_mode.as_deref().is_some_and(|s| s != "full")
        || profile.width > 8192
        || profile.height > 8192
        || profile.fps > 240
        || profile.bitrate_mbps > 1000
        || profile.width < 2
        || profile.height < 2
        || !profile.width.is_multiple_of(2)
        || !profile.height.is_multiple_of(2)
        || profile.fps == 0
        || profile.bitrate_mbps == 0
    {
        return Err(WanMediaActivationError::StartupFailed);
    }
    Ok(())
}

pub(super) fn default_wan_media_profile() -> MediaProfile {
    MediaProfile {
        width: DEFAULT_WAN_MEDIA_WIDTH,
        height: DEFAULT_WAN_MEDIA_HEIGHT,
        fps: DEFAULT_WAN_MEDIA_FPS,
        bitrate_mbps: DEFAULT_WAN_MEDIA_BITRATE_MBPS,
        codec: "h264".to_owned(),
        ..MediaProfile::default()
    }
}

#[cfg(any(test, debug_assertions))]
fn now_unix_us() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_micros().min(u128::from(u64::MAX)) as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod capture_profile_tests {
    use super::*;

    #[test]
    fn native_wan_media_profile_accepts_concrete_sdr_codecs() {
        let mut profile = default_wan_media_profile();
        assert!(validate_native_profile(&profile).is_ok());
        for (codec, supported) in [
            ("hevc", true),
            ("av1", true),
            ("vvc", false),
            ("auto", false),
        ] {
            profile.codec = codec.into();
            assert_eq!(
                validate_native_profile(&profile).is_ok(),
                supported,
                "{codec}"
            );
        }
    }

    #[test]
    fn macos_pointer_profile_is_bound_to_the_actual_wan_capture() {
        let profile = default_wan_media_profile();
        let mut negotiation = MediaProfileNegotiation {
            requested: profile.clone(),
            selected: profile.clone(),
            status: "accepted".into(),
            reason: None,
            selected_source_id: None,
            selected_width: Some(profile.width),
            selected_height: Some(profile.height),
            downgrade_reason: None,
        };
        assert!(
            bind_macos_capture_profile(&mut negotiation, "display:1", "display:2", &profile)
                .is_err()
        );
        let mut resized = profile.clone();
        resized.width += 2;
        assert!(
            bind_macos_capture_profile(&mut negotiation, "display:1", "display:1", &resized)
                .is_err()
        );
        assert!(negotiation.selected_source_id.is_none());
        bind_macos_capture_profile(&mut negotiation, "display:1", "display:1", &profile).unwrap();
        assert_eq!(negotiation.selected_source_id.as_deref(), Some("display:1"));
    }

    #[test]
    fn wide_desktop_wan_capture_encodes_and_decodes_the_exact_approved_profile() {
        let profile = default_wan_media_profile();
        let timestamp = 55_000;
        // Common Retina aspect ratio differs from the approved 16:9 WAN frame.
        let source = CapturedFrame::from_cpu(
            2880,
            1800,
            FramePixelFormat::Rgb24,
            timestamp,
            vec![73; 2880 * 1800 * 3],
        );
        let frame = prepare_frame_for_h264(source, &profile).unwrap();
        assert_eq!((frame.width, frame.height), (1280, 720));
        assert_eq!(frame.timestamp_us, timestamp);
        let mut encoder = BackendEncoder::new_with_bitrate(
            profile.width as usize,
            profile.height as usize,
            profile.fps,
            profile.bitrate_mbps * 1_000_000,
        )
        .unwrap();
        let units = encoder
            .encode(&frame)
            .expect("approved-profile frame must encode");
        assert!(units.iter().any(|unit| unit.is_keyframe));
        let mut decoder = BackendDecoder::new().unwrap();
        for unit in units {
            decoder.push_access_unit(&unit.bytes).unwrap();
        }
        let decoded = decoder.drain_decoded_frames();
        assert!(!decoded.is_empty());
        assert!(decoded
            .iter()
            .all(|frame| (frame.width, frame.height) == (1280, 720)));
    }
}
