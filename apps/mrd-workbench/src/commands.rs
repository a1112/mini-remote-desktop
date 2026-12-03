use mrd_pipeline_core::VideoCodec;
use mrd_proto::SessionId;
use mrd_workbench::{test_harness, test_orchestrator, webrtc_host};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::{Arc, Mutex};

pub struct Workbench {
    test_harness: Arc<Mutex<test_harness::TestHarness>>,
    test_orchestrator: Arc<test_orchestrator::TestOrchestrator>,
    webrtc_host: Arc<tokio::sync::Mutex<webrtc_host::WebrtcHost>>,
}

impl Workbench {
    pub fn open(directory: std::path::PathBuf) -> anyhow::Result<Self> {
        let test_harness = Arc::new(Mutex::new(test_harness::TestHarness::new()?));
        let test_orchestrator = Arc::new(
            test_orchestrator::TestOrchestrator::new_with_telemetry_store(
                test_harness.clone(),
                mrd_test_telemetry::TelemetryStore::from_env_or_dir(directory),
            ),
        );
        Ok(Self {
            test_harness,
            test_orchestrator,
            webrtc_host: Default::default(),
        })
    }
}
#[derive(Debug, Serialize)]
struct BrowserWebrtcPreviewAnswer {
    session_id: String,
    answer_sdp: String,
}

fn ensure_rustls_crypto_provider() {
    static INSTALL: std::sync::Once = std::sync::Once::new();
    INSTALL.call_once(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

fn browser_webrtc_preview_codec_from_label(codec: Option<&str>) -> Result<VideoCodec, String> {
    match codec
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        None | Some("h264" | "h.264" | "avc" | "avc1") => Ok(VideoCodec::H264),
        Some("hevc" | "h265" | "h.265" | "hev1" | "hvc1") => Ok(VideoCodec::Hevc),
        Some("av1") => Ok(VideoCodec::Av1),
        Some("vvc" | "h266" | "h.266") => {
            Err("browser WebRTC preview does not support H.266/VVC in current browsers".to_string())
        }
        Some(other) => Err(format!("unsupported browser WebRTC preview codec: {other}")),
    }
}

#[cfg(test)]
mod browser_webrtc_preview_tests {
    use super::*;

    #[test]
    fn browser_webrtc_preview_codec_labels_parse_h264_and_hevc() {
        assert_eq!(
            browser_webrtc_preview_codec_from_label(None).unwrap(),
            VideoCodec::H264
        );
        assert_eq!(
            browser_webrtc_preview_codec_from_label(Some("h265")).unwrap(),
            VideoCodec::Hevc
        );
        assert_eq!(
            browser_webrtc_preview_codec_from_label(Some("h.265")).unwrap(),
            VideoCodec::Hevc
        );
        assert_eq!(
            browser_webrtc_preview_codec_from_label(Some("hevc")).unwrap(),
            VideoCodec::Hevc
        );
    }

    #[test]
    fn browser_webrtc_preview_codec_labels_parse_av1() {
        assert_eq!(
            browser_webrtc_preview_codec_from_label(Some("av1")).unwrap(),
            VideoCodec::Av1
        );
    }

    #[test]
    fn browser_webrtc_preview_codec_rejects_vvc() {
        let error = browser_webrtc_preview_codec_from_label(Some("h266")).unwrap_err();

        assert!(error.contains("H.266/VVC"));
    }
}

#[derive(Deserialize)]
#[serde(tag = "command", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    BrowserWebrtcPreviewStart {
        session_id: String,
        offer_sdp: String,
        fps: Option<u32>,
        width: Option<u32>,
        height: Option<u32>,
        codec: Option<String>,
        h264_profile: Option<String>,
        bitrate_mbps: Option<u32>,
        source_id: Option<String>,
    },
    BrowserWebrtcPreviewStop {
        session_id: String,
    },
    TestHarnessStart {},
    TestHarnessStop {},
    TestHarnessSetChain {
        chain: String,
    },
    TestHarnessSetCustom {
        capture: String,
        encoder: String,
        decoder: String,
    },
    TestHarnessGetChain {},
    TestHarnessGetMetrics {},
    TestHarnessGetComparisonResult {},
    TestListScenarios {},
    TestGetCapabilities {},
    TestListWindowCaptureTargets {},
    TestListWindowCaptureTargetsWithPreviews {
        limit: Option<usize>,
    },
    TestListCaptureShareSources {},
    TestListCaptureShareSourcesWithPreviews {
        limit: Option<usize>,
    },
    TestStartRun {
        scenario_id: String,
        config: test_orchestrator::TestConfigData,
    },
    TestRecordExternalRun {
        record: test_orchestrator::ExternalTestRunRecord,
    },
    TestStopRun {
        run_id: String,
    },
    TestListRuns {
        scenario_id: Option<String>,
        status: Option<String>,
        limit: Option<usize>,
    },
    TestGetRun {
        run_id: String,
    },
    TestGetRunEvents {
        run_id: String,
    },
    TestGetRunMetrics {
        run_id: String,
    },
    TestGetRunArtifacts {
        run_id: String,
    },
    TestGetRunTelemetry {
        run_id: String,
        query: Option<mrd_test_telemetry::TelemetryQuery>,
    },
    TestListPresets {},
    TestSavePreset {
        name: String,
        description: String,
        scenario_id: String,
        config: test_orchestrator::TestConfigData,
    },
    TestDeletePreset {
        preset_id: String,
    },
}

pub async fn execute(state: &Workbench, command: Command) -> Result<Value, String> {
    match command {
        Command::BrowserWebrtcPreviewStart {
            session_id,
            offer_sdp,
            fps,
            width,
            height,
            codec,
            h264_profile,
            bitrate_mbps,
            source_id,
        } => serde_json::to_value(
            browser_webrtc_preview_start(
                state,
                session_id,
                offer_sdp,
                fps,
                width,
                height,
                codec,
                h264_profile,
                bitrate_mbps,
                source_id,
            )
            .await?,
        ),
        Command::BrowserWebrtcPreviewStop { session_id } => {
            serde_json::to_value(browser_webrtc_preview_stop(state, session_id).await?)
        }
        Command::TestHarnessStart {} => serde_json::to_value(test_harness_start(state).await?),
        Command::TestHarnessStop {} => serde_json::to_value(test_harness_stop(state).await?),
        Command::TestHarnessSetChain { chain } => {
            serde_json::to_value(test_harness_set_chain(state, chain)?)
        }
        Command::TestHarnessSetCustom {
            capture,
            encoder,
            decoder,
        } => serde_json::to_value(test_harness_set_custom(state, capture, encoder, decoder)?),
        Command::TestHarnessGetChain {} => serde_json::to_value(test_harness_get_chain(state)),
        Command::TestHarnessGetMetrics {} => {
            serde_json::to_value(test_harness_get_metrics(state).await?)
        }
        Command::TestHarnessGetComparisonResult {} => {
            serde_json::to_value(test_harness_get_comparison_result(state).await?)
        }
        Command::TestListScenarios {} => serde_json::to_value(test_list_scenarios(state)),
        Command::TestGetCapabilities {} => {
            serde_json::to_value(test_get_capabilities(state).await?)
        }
        Command::TestListWindowCaptureTargets {} => {
            serde_json::to_value(test_list_window_capture_targets()?)
        }
        Command::TestListWindowCaptureTargetsWithPreviews { limit } => {
            serde_json::to_value(test_list_window_capture_targets_with_previews(limit)?)
        }
        Command::TestListCaptureShareSources {} => {
            serde_json::to_value(test_list_capture_share_sources()?)
        }
        Command::TestListCaptureShareSourcesWithPreviews { limit } => {
            serde_json::to_value(test_list_capture_share_sources_with_previews(limit)?)
        }
        Command::TestStartRun {
            scenario_id,
            config,
        } => serde_json::to_value(test_start_run(state, scenario_id, config).await?),
        Command::TestRecordExternalRun { record } => {
            serde_json::to_value(test_record_external_run(state, record).await?)
        }
        Command::TestStopRun { run_id } => {
            serde_json::to_value(test_stop_run(state, run_id).await?)
        }
        Command::TestListRuns {
            scenario_id,
            status,
            limit,
        } => serde_json::to_value(test_list_runs(state, scenario_id, status, limit)),
        Command::TestGetRun { run_id } => serde_json::to_value(test_get_run(state, run_id)),
        Command::TestGetRunEvents { run_id } => {
            serde_json::to_value(test_get_run_events(state, run_id))
        }
        Command::TestGetRunMetrics { run_id } => {
            serde_json::to_value(test_get_run_metrics(state, run_id))
        }
        Command::TestGetRunArtifacts { run_id } => {
            serde_json::to_value(test_get_run_artifacts(state, run_id))
        }
        Command::TestGetRunTelemetry { run_id, query } => {
            serde_json::to_value(test_get_run_telemetry(state, run_id, query)?)
        }
        Command::TestListPresets {} => serde_json::to_value(test_list_presets(state)),
        Command::TestSavePreset {
            name,
            description,
            scenario_id,
            config,
        } => serde_json::to_value(test_save_preset(
            state,
            name,
            description,
            scenario_id,
            config,
        )),
        Command::TestDeletePreset { preset_id } => {
            serde_json::to_value(test_delete_preset(state, preset_id)?)
        }
    }
    .map_err(|error| error.to_string())
}

async fn browser_webrtc_preview_start(
    state: &Workbench,
    session_id: String,
    offer_sdp: String,
    fps: Option<u32>,
    width: Option<u32>,
    height: Option<u32>,
    codec: Option<String>,
    h264_profile: Option<String>,
    bitrate_mbps: Option<u32>,
    source_id: Option<String>,
) -> Result<BrowserWebrtcPreviewAnswer, String> {
    ensure_rustls_crypto_provider();

    // The Tauri preview sender consumes encoded access units from the already
    // running local test harness. Width/height/bitrate/source are applied when
    // that harness run is started from the frontend.
    let _ = (width, height, bitrate_mbps, source_id);
    let session_id = SessionId(session_id);
    let fps = fps.unwrap_or(60).clamp(1, 144);
    let h264_profile = h264_profile.unwrap_or_else(|| "baseline".to_string());
    let codec = browser_webrtc_preview_codec_from_label(codec.as_deref())?;
    let encoded_access_units = state
        .test_harness
        .lock()
        .unwrap()
        .subscribe_encoded_access_units();
    let mut host = state.webrtc_host.lock().await;
    match codec {
        VideoCodec::H264 => {
            host.prepare_browser_h264_sender(session_id.clone(), fps, &h264_profile)
                .await?;
        }
        VideoCodec::Hevc => {
            host.prepare_browser_hevc_sender(session_id.clone(), fps)
                .await?;
        }
        VideoCodec::Av1 => {
            host.prepare_browser_av1_sender(session_id.clone(), fps)
                .await?;
        }
        VideoCodec::Vvc => {
            return Err(
                "browser WebRTC preview does not support H.266/VVC in current browsers".to_string(),
            );
        }
    }
    host.apply_remote_offer(session_id.clone(), offer_sdp)
        .await?;
    let answer = host.create_answer(session_id.clone()).await?;
    host.start_encoded_access_unit_sender_with_codec(
        session_id,
        fps,
        codec,
        &h264_profile,
        encoded_access_units,
    )
    .await?;

    Ok(BrowserWebrtcPreviewAnswer {
        session_id: answer.session_id.0,
        answer_sdp: answer.sdp,
    })
}

async fn browser_webrtc_preview_stop(state: &Workbench, session_id: String) -> Result<(), String> {
    let session_id = SessionId(session_id);
    let mut host = state.webrtc_host.lock().await;
    if host.snapshot(&session_id).is_some() {
        host.close_session(&session_id).await?;
    }
    Ok(())
}

async fn test_harness_start(state: &Workbench) -> Result<(), String> {
    let test_harness = state.test_harness.clone();
    tokio::task::spawn_blocking(move || {
        test_harness
            .lock()
            .unwrap()
            .start_replacing_existing()
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

async fn test_harness_stop(state: &Workbench) -> Result<(), String> {
    let test_harness = state.test_harness.clone();
    tokio::task::spawn_blocking(move || {
        test_harness
            .lock()
            .unwrap()
            .stop()
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

fn test_harness_set_chain(state: &Workbench, chain: String) -> Result<(), String> {
    use test_harness::TestChain;
    let parsed = match chain.as_str() {
        "capture_only" => TestChain::CaptureOnly,
        "nvenc_nvdec" => TestChain::NvencNvdec,
        "nvenc_only" => TestChain::NvencOnly,
        "openh264" => TestChain::OpenH264,
        _ => return Err(format!("未知的测试链路: {}", chain)),
    };
    state.test_harness.lock().unwrap().set_chain(parsed);
    Ok(())
}

fn test_harness_set_custom(
    state: &Workbench,
    capture: String,
    encoder: String,
    decoder: String,
) -> Result<(), String> {
    use test_harness::{CaptureType, DecoderType, EncoderType, TestChain};

    let capture = match capture.as_str() {
        "dxgi" => CaptureType::Dxgi,
        "winrt" => CaptureType::Winrt,
        "macos" => CaptureType::Macos,
        #[cfg(target_os = "linux")]
        "linux" => CaptureType::Linux,
        "synthetic" => CaptureType::Synthetic,
        _ => return Err(format!("Unsupported capture type: {}", capture)),
    };
    let encoder = match encoder.as_str() {
        "none" => EncoderType::None,
        "nvenc_h264" => EncoderType::NvencH264,
        "nvenc_av1" => EncoderType::NvencAv1,
        "nvenc_hevc" | "hevc" => EncoderType::NvencHevc,
        "nvenc_hevc_main10" | "hevc_main10" | "hevc-main10" => EncoderType::NvencHevcMain10,
        "openh264" | "software_h264" | "h264_software" | "software-h264" | "h264-software"
        | "sw_h264" => EncoderType::OpenH264,
        "videotoolbox_h264" | "videotoolbox" => EncoderType::VideoToolboxH264,
        "videotoolbox_hevc" => EncoderType::VideoToolboxHevc,
        _ => return Err(format!("Unsupported encoder type: {}", encoder)),
    };
    let decoder = match decoder.as_str() {
        "none" => DecoderType::None,
        "nvdec" => DecoderType::Nvdec,
        "software" | "software_h264" | "h264_software" | "software-h264" | "h264-software"
        | "openh264" => DecoderType::Software,
        "ffmpeg_vvc" | "vvc_ffmpeg" | "ffmpeg_h266" | "h266_ffmpeg" => DecoderType::FfmpegVvc,
        "linux_h264" | "gstreamer_h264" | "vaapi_h264" => DecoderType::LinuxH264,
        "linux_hevc" | "gstreamer_hevc" | "vaapi_hevc" => DecoderType::LinuxHevc,
        "linux_hevc_main10" | "gstreamer_hevc_main10" | "vaapi_hevc_main10" => {
            DecoderType::LinuxHevcMain10
        }
        "videotoolbox" => DecoderType::VideoToolbox,
        _ => return Err(format!("Unsupported decoder type: {}", decoder)),
    };

    state
        .test_harness
        .lock()
        .unwrap()
        .set_chain(TestChain::Custom {
            capture,
            encoder,
            decoder,
        });
    Ok(())
}

fn test_harness_get_chain(state: &Workbench) -> String {
    use test_harness::TestChain;
    match state.test_harness.lock().unwrap().get_chain() {
        TestChain::CaptureOnly => "capture_only".to_string(),
        TestChain::NvencNvdec => "nvenc_nvdec".to_string(),
        TestChain::NvencOnly => "nvenc_only".to_string(),
        TestChain::OpenH264 => "openh264".to_string(),
        #[cfg(target_os = "linux")]
        TestChain::LinuxOpenh264 => "linux_openh264".to_string(),
        TestChain::Custom { .. } => "custom".to_string(),
    }
}

async fn test_harness_get_metrics(
    state: &Workbench,
) -> Result<test_harness::HarnessMetrics, String> {
    let test_harness = state.test_harness.clone();
    tokio::task::spawn_blocking(move || Ok(test_harness.lock().unwrap().get_metrics()))
        .await
        .map_err(|e| e.to_string())?
}

async fn test_harness_get_comparison_result(
    state: &Workbench,
) -> Result<mrd_observability::PipelineComparisonResult, String> {
    let test_harness = state.test_harness.clone();
    tokio::task::spawn_blocking(move || {
        Ok(test_harness
            .lock()
            .unwrap()
            .get_pipeline_comparison_result())
    })
    .await
    .map_err(|e| e.to_string())?
}

fn test_list_scenarios(state: &Workbench) -> Vec<test_orchestrator::TestScenario> {
    state.test_orchestrator.list_scenarios()
}

async fn test_get_capabilities(
    state: &Workbench,
) -> Result<test_orchestrator::EnvironmentSnapshot, String> {
    let orchestrator = state.test_orchestrator.clone();
    tokio::task::spawn_blocking(move || orchestrator.get_capabilities().map_err(|e| e.to_string()))
        .await
        .map_err(|e| e.to_string())?
}

fn test_list_window_capture_targets() -> Result<Vec<test_orchestrator::WindowCaptureTarget>, String>
{
    test_orchestrator::list_window_capture_targets().map_err(|e| e.to_string())
}

fn test_list_window_capture_targets_with_previews(
    limit: Option<usize>,
) -> Result<Vec<test_orchestrator::WindowCaptureTarget>, String> {
    test_orchestrator::list_window_capture_targets_with_previews(limit).map_err(|e| e.to_string())
}

fn test_list_capture_share_sources(
) -> Result<Vec<test_orchestrator::CaptureShareSourceTarget>, String> {
    test_orchestrator::list_capture_share_sources().map_err(|e| e.to_string())
}

fn test_list_capture_share_sources_with_previews(
    limit: Option<usize>,
) -> Result<Vec<test_orchestrator::CaptureShareSourceTarget>, String> {
    test_orchestrator::list_capture_share_sources_with_previews(limit).map_err(|e| e.to_string())
}

async fn test_start_run(
    state: &Workbench,
    scenario_id: String,
    config: test_orchestrator::TestConfigData,
) -> Result<String, String> {
    let orchestrator = state.test_orchestrator.clone();
    tokio::task::spawn_blocking(move || {
        orchestrator
            .start_run(scenario_id, config)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

async fn test_record_external_run(
    state: &Workbench,
    record: test_orchestrator::ExternalTestRunRecord,
) -> Result<String, String> {
    let orchestrator = state.test_orchestrator.clone();
    tokio::task::spawn_blocking(move || {
        orchestrator
            .record_external_run(record)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

async fn test_stop_run(state: &Workbench, run_id: String) -> Result<(), String> {
    let orchestrator = state.test_orchestrator.clone();
    tokio::task::spawn_blocking(move || orchestrator.stop_run(&run_id).map_err(|e| e.to_string()))
        .await
        .map_err(|e| e.to_string())?
}

fn test_list_runs(
    state: &Workbench,
    scenario_id: Option<String>,
    status: Option<String>,
    limit: Option<usize>,
) -> Vec<test_orchestrator::TestRun> {
    state
        .test_orchestrator
        .list_runs(scenario_id, status, limit)
}

fn test_get_run(state: &Workbench, run_id: String) -> Option<test_orchestrator::TestRun> {
    state.test_orchestrator.get_run(&run_id)
}

fn test_get_run_events(
    state: &Workbench,
    run_id: String,
) -> Vec<test_orchestrator::TestStageEvent> {
    state.test_orchestrator.get_run_events(&run_id)
}

fn test_get_run_metrics(
    state: &Workbench,
    run_id: String,
) -> std::collections::HashMap<String, test_orchestrator::MetricSeries> {
    state.test_orchestrator.get_run_metrics(&run_id)
}

fn test_get_run_artifacts(state: &Workbench, run_id: String) -> Vec<test_orchestrator::Artifact> {
    state.test_orchestrator.get_run_artifacts(&run_id)
}

fn test_get_run_telemetry(
    state: &Workbench,
    run_id: String,
    query: Option<mrd_test_telemetry::TelemetryQuery>,
) -> Result<mrd_test_telemetry::TelemetryBundle, String> {
    state
        .test_orchestrator
        .get_run_telemetry(&run_id, query.unwrap_or_default())
        .map_err(|error| error.to_string())
}

fn test_list_presets(state: &Workbench) -> Vec<test_orchestrator::TestPreset> {
    state.test_orchestrator.list_presets()
}

fn test_save_preset(
    state: &Workbench,
    name: String,
    description: String,
    scenario_id: String,
    config: test_orchestrator::TestConfigData,
) -> String {
    state
        .test_orchestrator
        .save_preset(name, description, scenario_id, config)
}

fn test_delete_preset(state: &Workbench, preset_id: String) -> Result<(), String> {
    state
        .test_orchestrator
        .delete_preset(&preset_id)
        .map_err(|e| e.to_string())
}
