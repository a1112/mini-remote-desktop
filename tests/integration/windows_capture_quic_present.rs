#![cfg(windows)]

use std::{
    collections::{HashMap, VecDeque},
    env, fs,
    time::{Duration, Instant},
};

use anyhow::{anyhow, bail, ensure, Context, Result};
use mrd_capture_winrt::WinrtCapture;
use mrd_decode_nvdec::{
    NvdecCodecKind, NvdecDecodedFrame, NvdecDecodedFrameData, NvdecDecoder, NvdecOutputMode,
};
use mrd_encode_nvenc::{NvencH264Encoder, NvencHevcEncoder};
use mrd_encode_nvenc_av1::NvencAv1Encoder;
use mrd_pipeline_core::{CapturedFrame, EncodedAccessUnit, VideoEncoder};
use mrd_render::{RenderTarget, RendererInstance};
use mrd_render_d3d11::D3d11Renderer;
use mrd_transport_quic_quinn::{
    fragment_media_payload_v3, QuicAuReassemblerConfig, QuicMediaCodec, QuicMediaFrame,
    QuicMediaPayloadType, QuicMediaReassembler, QuinnDatagramPair,
};
use serde_json::{json, Value};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, RegisterClassW, WNDCLASSW,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
};

#[path = "windows_loopback_quality/mod.rs"]
mod windows_loopback_quality;
use windows_loopback_quality::QualitySampler;

const DEFAULT_WIDTH: usize = 640;
const DEFAULT_HEIGHT: usize = 360;
const DEFAULT_FPS: u32 = 60;
const DEFAULT_BITRATE: u32 = 4_000_000;
const DEFAULT_WARMUP: usize = 20;
const DEFAULT_FRAMES: usize = 300;
const DEFAULT_BUDGET_MS: f64 = 1.5;
const MAX_ENCODER_TAIL_ATTEMPTS: usize = 8;

#[derive(Clone, Copy)]
enum MemoryPath {
    Cpu,
    SharedCapture,
    SharedBoth,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CaptureSourceKind {
    Window,
    Monitor,
}

fn parse_capture_source_kind(value: &str) -> Result<CaptureSourceKind> {
    match value.trim().to_ascii_lowercase().as_str() {
        "window" => Ok(CaptureSourceKind::Window),
        "monitor" | "primary_monitor" => Ok(CaptureSourceKind::Monitor),
        other => bail!("unknown MRD_WINDOWS_LOOPBACK_SOURCE: {other}. expected window or monitor"),
    }
}

fn report_metadata(memory: MemoryPath, source: CaptureSourceKind) -> Value {
    json!({
        "memory_path": memory.name(),
        "source": match source {
            CaptureSourceKind::Window => "window",
            CaptureSourceKind::Monitor => "monitor",
        },
        "pipeline_boundary": if matches!(memory, MemoryPath::SharedBoth) { "D3D11 Present API" } else { "NVDEC decoded frame" },
        "quality_boundary": if matches!(memory, MemoryPath::SharedBoth) { Some("post-present sampled GPU readback in a separate pass") } else { None },
    })
}

fn decoded_frame_to_render_frame(frame: &NvdecDecodedFrame) -> mrd_render::RenderFrame {
    match &frame.data {
        NvdecDecodedFrameData::CpuRgb24(data) => {
            mrd_render::RenderFrame::from_rgb24(frame.width, frame.height, data.clone())
        }
        NvdecDecodedFrameData::CpuNv12 { data, pitch } => {
            mrd_render::RenderFrame::from_nv12(frame.width, frame.height, data.clone(), *pitch)
        }
        NvdecDecodedFrameData::CpuP010 { data, pitch } => {
            mrd_render::RenderFrame::from_p010(frame.width, frame.height, data.clone(), *pitch)
        }
        #[cfg(windows)]
        NvdecDecodedFrameData::D3D11SharedNv12 {
            shared_handle_y,
            shared_handle_uv,
            lease,
            ..
        } => mrd_render::RenderFrame::from_d3d11_shared_nv12(
            frame.width,
            frame.height,
            *shared_handle_y,
            *shared_handle_uv,
        )
        .with_gpu_lease(lease.clone()),
        #[cfg(windows)]
        NvdecDecodedFrameData::D3D11SharedP010 {
            shared_handle_y,
            shared_handle_uv,
            lease,
            ..
        } => mrd_render::RenderFrame::from_d3d11_shared_p010(
            frame.width,
            frame.height,
            *shared_handle_y,
            *shared_handle_uv,
        )
        .with_gpu_lease(lease.clone()),
    }
}

impl MemoryPath {
    fn parse(value: &str) -> Result<Self> {
        match value {
            "cpu" => Ok(Self::Cpu),
            "shared_capture" => Ok(Self::SharedCapture),
            "shared_both" => Ok(Self::SharedBoth),
            _ => bail!("unknown MRD_WINDOWS_LOOPBACK_MEMORY: {value}"),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Cpu => "cpu",
            Self::SharedCapture => "shared_capture",
            Self::SharedBoth => "shared_both",
        }
    }

    fn uses_shared_capture(self) -> bool {
        !matches!(self, Self::Cpu)
    }
}

struct CodecCase {
    name: &'static str,
    wire: QuicMediaCodec,
    decoder: NvdecCodecKind,
    profile_id: u32,
    encoder: Box<dyn VideoEncoder>,
}

struct PresentSinkWindow {
    hwnd: HWND,
}

struct PresentTarget {
    renderer: D3d11Renderer,
    _sink: PresentSinkWindow,
}

impl PresentSinkWindow {
    fn new(width: usize, height: usize) -> Result<Self> {
        unsafe extern "system" fn window_proc(
            hwnd: HWND,
            message: u32,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> LRESULT {
            unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
        }

        fn wide(value: &str) -> Vec<u16> {
            value.encode_utf16().chain(std::iter::once(0)).collect()
        }

        let class_name = wide("MrdSharedLoopbackPresentSink");
        let title = wide("MRD shared loopback Present sink");
        let module = unsafe { GetModuleHandleW(None) }
            .map_err(|error| anyhow!("get loopback sink module handle failed: {error}"))?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: HINSTANCE(module.0),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        unsafe {
            let _ = RegisterClassW(&class);
        }

        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                PCWSTR(class_name.as_ptr()),
                PCWSTR(title.as_ptr()),
                WS_POPUP,
                0,
                0,
                i32::try_from(width)?,
                i32::try_from(height)?,
                None,
                None,
                Some(HINSTANCE(module.0)),
                None,
            )
        }
        .map_err(|error| anyhow!("create loopback Present sink window failed: {error}"))?;
        let sink = Self { hwnd };
        let mut rect = RECT::default();
        unsafe { GetClientRect(hwnd, &mut rect) }?;
        ensure!(
            (rect.right - rect.left, rect.bottom - rect.top) == (width as i32, height as i32),
            "Present target client size differs from the encoded frame"
        );
        Ok(sink)
    }

    fn value(&self) -> isize {
        self.hwnd.0 as isize
    }
}

impl Drop for PresentSinkWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

impl PresentTarget {
    fn new(width: usize, height: usize) -> Result<Self> {
        let sink = PresentSinkWindow::new(width, height)?;
        let mut renderer = D3d11Renderer::new()
            .map_err(|error| anyhow!("create D3D11 Present renderer failed: {error}"))?;
        renderer
            .attach_target(RenderTarget::WindowHandle(sink.value()))
            .map_err(|error| anyhow!("attach D3D11 Present sink failed: {error}"))?;
        Ok(Self {
            renderer,
            _sink: sink,
        })
    }
}

fn make_codec(
    codec: &str,
    width: usize,
    height: usize,
    fps: u32,
    bitrate: u32,
) -> Result<CodecCase> {
    match codec {
        "h264" => {
            let mut encoder =
                NvencH264Encoder::new_max_speed_with_bitrate(width, height, fps, bitrate)?;
            if let Ok(value) = env::var("MRD_WINDOWS_LOOPBACK_DIRECT_SHARED_ENCODE") {
                encoder.set_direct_shared_input_enabled(is_report_only_value(&value));
            }
            Ok(CodecCase {
                name: "h264",
                wire: QuicMediaCodec::H264,
                decoder: NvdecCodecKind::H264,
                profile_id: 1,
                encoder: Box::new(encoder),
            })
        }
        "hevc_main" => Ok(CodecCase {
            name: "hevc_main",
            wire: QuicMediaCodec::Hevc,
            decoder: NvdecCodecKind::Hevc,
            profile_id: 2,
            encoder: Box::new(NvencHevcEncoder::new_main_with_bitrate(
                width, height, fps, bitrate,
            )?),
        }),
        "hevc_main10" => Ok(CodecCase {
            name: "hevc_main10",
            wire: QuicMediaCodec::Hevc,
            decoder: NvdecCodecKind::HevcMain10,
            profile_id: 3,
            encoder: Box::new(NvencHevcEncoder::new_main10_with_bitrate(
                width, height, fps, bitrate,
            )?),
        }),
        "av1_main" => Ok(CodecCase {
            name: "av1_main",
            wire: QuicMediaCodec::Av1,
            decoder: NvdecCodecKind::Av1,
            profile_id: 4,
            encoder: Box::new(NvencAv1Encoder::new_low_latency_with_bitrate(
                width, height, fps, bitrate,
            )?),
        }),
        _ => bail!("unsupported MRD_WINDOWS_LOOPBACK_CODEC: {codec}"),
    }
}

#[test]
fn report_contract_distinguishes_capture_and_measured_fps() {
    let report = json!({
        "capture_throughput_fps": 900.0,
        "source_fps": Value::Null,
        "measured_fps": 59.9,
    });

    assert_ne!(report["capture_throughput_fps"], report["source_fps"]);
    assert!(report["source_fps"].is_null());
    assert!(report.get("measured_fps").is_some());
}

#[test]
#[ignore = "requires an interactive Windows desktop, a visible window HWND, and supported codecs"]
fn windows_capture_quic_v3_window_capture() -> Result<()> {
    let previous_dpi =
        unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    ensure!(
        !previous_dpi.0.is_null(),
        "set per-monitor DPI awareness for the benchmark thread"
    );
    let result = run_loopback();
    unsafe { SetThreadDpiAwarenessContext(previous_dpi) };
    result
}

fn run_loopback() -> Result<()> {
    let report_path = env::var("MRD_WINDOWS_LOOPBACK_REPORT")
        .context("set MRD_WINDOWS_LOOPBACK_REPORT to a writable JSON path")?;
    let capture_backend =
        env::var("MRD_WINDOWS_LOOPBACK_CAPTURE").unwrap_or_else(|_| "wgc".to_string());
    ensure!(
        capture_backend.eq_ignore_ascii_case("wgc"),
        "single-window capture uses WGC/WinRT. DXGI is display-only"
    );

    let source = parse_capture_source_kind(
        &env::var("MRD_WINDOWS_LOOPBACK_SOURCE").unwrap_or_else(|_| "window".to_string()),
    )?;
    let source_hwnd = if source == CaptureSourceKind::Window {
        let hwnd_text = env::var("MRD_CAPTURE_WINDOW_HWND")
            .context("set MRD_CAPTURE_WINDOW_HWND to a visible window handle")?;
        Some(parse_hwnd(&hwnd_text)?)
    } else {
        None
    };
    let monitor_index = parse_env_u32("MRD_WINDOWS_LOOPBACK_MONITOR_INDEX", 0)?;
    let monitor_device = env::var("MRD_WINDOWS_LOOPBACK_MONITOR_DEVICE")
        .ok()
        .filter(|v| !v.trim().is_empty());
    let memory = MemoryPath::parse(
        &env::var("MRD_WINDOWS_LOOPBACK_MEMORY").unwrap_or_else(|_| "cpu".to_string()),
    )?;
    let codec_name = env::var("MRD_WINDOWS_LOOPBACK_CODEC").unwrap_or_else(|_| "h264".to_string());
    let width = parse_env_usize("MRD_WINDOWS_LOOPBACK_WIDTH", DEFAULT_WIDTH)?;
    let height = parse_env_usize("MRD_WINDOWS_LOOPBACK_HEIGHT", DEFAULT_HEIGHT)?;
    let fps = parse_env_u32("MRD_WINDOWS_LOOPBACK_FPS", DEFAULT_FPS)?;
    let bitrate = parse_env_u32("MRD_WINDOWS_LOOPBACK_BITRATE", DEFAULT_BITRATE)?;
    let warmup = parse_env_usize("MRD_WINDOWS_LOOPBACK_WARMUP", DEFAULT_WARMUP)?;
    let frames = parse_env_usize("MRD_WINDOWS_LOOPBACK_FRAMES", DEFAULT_FRAMES)?;
    let mtu = parse_env_usize("MRD_WINDOWS_LOOPBACK_MTU", 0)?;
    let latency_budget_ms = env::var("MRD_WINDOWS_LOOPBACK_LATENCY_BUDGET_MS")
        .map_or(Ok(DEFAULT_BUDGET_MS), |value| value.parse::<f64>())
        .context("parse MRD_WINDOWS_LOOPBACK_LATENCY_BUDGET_MS")?;
    ensure!(
        latency_budget_ms.is_finite() && latency_budget_ms > 0.0,
        "latency budget must be finite and positive"
    );
    let quality_every = parse_env_usize("MRD_WINDOWS_LOOPBACK_QUALITY_EVERY", 30)?.max(1);
    ensure!(
        ((width == 0 && height == 0) || (width >= 2 && height >= 2)) && fps > 0 && frames > 0,
        "invalid loopback dimensions or frame count"
    );

    let mut capture = match (source, memory.uses_shared_capture()) {
        (CaptureSourceKind::Window, true) => WinrtCapture::from_window_handle_shared_texture(
            source_hwnd.expect("window source HWND"),
        )
        .context("create shared WinRT window capture")?,
        (CaptureSourceKind::Window, false) => {
            WinrtCapture::from_window_handle(source_hwnd.expect("window source HWND"))
                .context("create WinRT window capture")?
        }
        (CaptureSourceKind::Monitor, true) if monitor_device.is_some() => {
            WinrtCapture::from_monitor_device_name_shared_texture(
                monitor_device.as_deref().unwrap(),
            )?
        }
        (CaptureSourceKind::Monitor, false) if monitor_device.is_some() => {
            WinrtCapture::from_monitor_device_name(monitor_device.as_deref().unwrap())?
        }
        (CaptureSourceKind::Monitor, true) => {
            WinrtCapture::from_monitor_index_shared_texture(monitor_index)
                .context("create shared WinRT monitor capture")?
        }
        (CaptureSourceKind::Monitor, false) => WinrtCapture::from_monitor_index(monitor_index)
            .context("create WinRT monitor capture")?,
    };
    let native_dimensions = (capture.width(), capture.height());
    if width != 0 {
        capture.set_target_dimensions(width, height);
    }
    let capture_started = Instant::now();
    capture.start().context("start WinRT capture")?;

    let (first_frame, first_frame_fresh) = capture
        .capture_frame_with_freshness(Duration::from_secs(3))
        .context("obtain the first WGC surface for codec configuration")?;
    let first_frame_ms = ms(capture_started.elapsed());
    ensure!(
        first_frame_fresh,
        "first WGC frame must come from the frame pool"
    );
    let encode_width = first_frame.width;
    let encode_height = first_frame.height;
    drop(first_frame);
    let mut codec = make_codec(&codec_name, encode_width, encode_height, fps, bitrate)?;
    let mut present_target = if matches!(memory, MemoryPath::SharedBoth) {
        Some(PresentTarget::new(encode_width, encode_height)?)
    } else {
        None
    };
    let mut decoder = if let Some(target) = present_target.as_ref() {
        let device_ptr = target.renderer.device_ptr();
        let mut decoder = unsafe {
            NvdecDecoder::new_for_codec_with_output_mode_and_d3d11_device_ptr(
                codec.decoder,
                NvdecOutputMode::CpuNv12,
                device_ptr,
            )
        }
        .map_err(|error| anyhow!(error))?;
        decoder.require_shared_texture();
        decoder
    } else {
        NvdecDecoder::new_for_codec_with_output_mode(codec.decoder, NvdecOutputMode::CpuNv12)
            .map_err(|error| anyhow!(error))?
    };
    let mut quality_sampler = present_target
        .as_ref()
        .map(|target| QualitySampler::new(&target.renderer, quality_every))
        .transpose()?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let pair = runtime.block_on(QuinnDatagramPair::loopback())?;
    let available_mtu = pair
        .client
        .max_datagram_size()
        .context("QUIC datagrams are unavailable")?;
    let effective_mtu = if mtu == 0 {
        available_mtu
    } else {
        available_mtu.min(mtu)
    };
    let mut reassembler = QuicMediaReassembler::new(QuicAuReassemblerConfig {
        frame_timeout: Duration::from_millis(250),
        max_pending_frames: 128,
    });

    // Keep GPU readbacks and their effects on the next submission out of the latency pass.
    // All three phases use the same negotiated loopback and warmed codec/renderer instances.
    let quality_frames = if quality_sampler.is_some() { frames } else { 0 };
    let input_count = warmup
        .checked_add(frames)
        .and_then(|n| n.checked_add(quality_frames))
        .context("loopback frame count overflow")?;
    ensure!(
        input_count < u32::MAX as usize,
        "too many frames for the media frame ID"
    );
    let period = Duration::from_secs_f64(1.0 / f64::from(fps));
    let mut next_request = Instant::now();
    let mut last_tag = 0_u64;
    let mut pending = VecDeque::<PendingInput>::new();
    let mut tail_input = None;
    let mut measured = Measurements::default();
    let mut quality_bytes = 0_u64;
    let mut quality_presented = 0;
    let mut quality_fresh = 0;
    let mut warmup_presented = 0;
    let mut measured_interval = FrameInterval::default();
    let mut quality_interval = FrameInterval::default();
    let mut completed = 0;
    let mut shared_before = None;
    let mut shared_after = None;

    for id in 0..input_count + MAX_ENCODER_TAIL_ATTEMPTS {
        if id >= input_count && pending.is_empty() {
            break;
        }
        if let Some(wait) = next_request.checked_duration_since(Instant::now()) {
            std::thread::sleep(wait);
        }
        let requested = Instant::now();
        next_request += period;
        if next_request <= requested {
            // Following a stall, resume live sampling without encoding a backlog of ticks.
            next_request = requested + period;
        }
        let mut frame = if id < input_count {
            let (mut frame, fresh) =
                capture.capture_frame_with_freshness(Duration::from_secs(1))?;
            let captured = Instant::now();
            ensure!(
                (frame.width, frame.height) == (encode_width, encode_height),
                "source resized during the run, rerun at its new dimensions"
            );
            // Preserve the media timestamp unit while making every input, including repeats, identifiable.
            last_tag = frame.timestamp_us.max(last_tag + 1);
            frame.timestamp_us = last_tag;
            let is_measured = (warmup..warmup + frames).contains(&id);
            if id == warmup {
                shared_before = codec.encoder.shared_input_stats().cloned();
            }
            if id == warmup + frames {
                measured_interval.finish(requested);
            }
            if is_measured {
                measured_interval.start(requested);
            } else if id >= warmup + frames {
                quality_interval.start(requested);
                quality_fresh += usize::from(fresh);
            }
            let quality_id = id.checked_sub(warmup + frames);
            pending.push_back(PendingInput {
                id,
                tag: last_tag,
                requested,
                captured,
                fresh,
                reference: quality_id
                    .filter(|&n| {
                        windows_loopback_quality::should_sample(n, quality_every, quality_frames)
                    })
                    .map(|_| frame.clone()),
            });
            if id + 1 == input_count {
                tail_input = Some(frame.clone());
            }
            frame
        } else {
            tail_input
                .as_ref()
                .context("missing encoder tail input")?
                .clone()
        };
        if id >= input_count {
            last_tag += 1;
            frame.timestamp_us = last_tag;
        }
        let submitted = Instant::now();
        let units = codec.encoder.encode(&frame)?;
        let encoded_at = Instant::now();
        if id + 1 == warmup + frames {
            shared_after = codec.encoder.shared_input_stats().cloned();
        }
        if (warmup..warmup + frames).contains(&id) {
            measured.encode_call.push(ms(encoded_at - submitted));
        }
        drop(frame);

        for unit in units {
            if pending.is_empty() && id >= input_count {
                break;
            }
            let input = match_input(&mut pending, unit.timestamp_us)?;
            let network_started = Instant::now();
            let (received, sent_count, receive_count) = runtime.block_on(transfer_access_unit(
                &pair,
                &mut reassembler,
                &codec,
                input.id as u32,
                &unit,
                effective_mtu,
            ))?;
            let reassembled = Instant::now();
            decoder
                .push_access_unit(&received.payload)
                .map_err(|e| anyhow!(e))?;
            let mut decoded = decoder.drain_decoded_frames();
            let decoded_at = Instant::now();
            // NVDEC END_OF_PICTURE with these low-delay profiles yields exactly one picture per AU.
            ensure!(
                decoded.len() == 1,
                "cannot match {} decoded pictures to AU {}",
                decoded.len(),
                input.id
            );
            let decoded = decoded.pop().unwrap();
            let mut presented = None;
            if let Some(target) = &mut present_target {
                ensure!(
                    decoded.d3d11_shared_handles().is_some() && decoded.gpu_lease().is_some(),
                    "shared_both decoded a frame without leased GPU planes"
                );
                target
                    .renderer
                    .upload_frame(decoded_frame_to_render_frame(&decoded))?;
                let events = target.renderer.drain_present_events();
                ensure!(
                    events.len() <= 1,
                    "more than one Present event for one upload"
                );
                presented = events.first().map(|event| event.presented_at);
            }
            ensure!(
                received.payload.as_ref() == unit.bytes.as_slice(),
                "received bytes differ from encoded AU {}",
                input.id
            );
            completed += 1;
            if input.id < warmup {
                warmup_presented += usize::from(presented.is_some());
                continue;
            }
            if let Some(quality_id) = input.id.checked_sub(warmup + frames) {
                quality_bytes += unit.bytes.len() as u64;
                quality_presented += usize::from(presented.is_some());
                if let (Some(_), Some(reference), Some(sampler)) =
                    (presented, &input.reference, &mut quality_sampler)
                {
                    sampler.sample(quality_id, unit.is_keyframe, reference, &decoded)?;
                }
                continue;
            }
            measured.capture.push(ms(input.captured - input.requested));
            measured.encode.push(ms(encoded_at - input.captured));
            measured.network.push(ms(reassembled - network_started));
            measured.decode.push(ms(decoded_at - reassembled));
            measured
                .request_to_decode
                .push(ms(decoded_at - input.requested));
            measured.encoded_bytes += unit.bytes.len() as u64;
            measured.keyframes += usize::from(unit.is_keyframe);
            measured.sent += sent_count;
            measured.received += receive_count;
            measured.fresh += usize::from(input.fresh);
            if let Some(target) = &present_target {
                let snapshot = target.renderer.snapshot();
                if let Some(time) = presented {
                    let elapsed = ms(time - input.requested);
                    measured.present.push(elapsed);
                    if input.fresh {
                        measured.fresh_present.push(elapsed);
                    }
                    measured.render.push(ms(time - decoded_at));
                    measured.within_budget += usize::from(elapsed <= latency_budget_ms);
                } else {
                    *measured
                        .skips
                        .entry(
                            snapshot
                                .last_present_status
                                .unwrap_or_else(|| "unknown".into()),
                        )
                        .or_default() += 1;
                }
                measured
                    .resource
                    .extend(snapshot.last_render_shared_resource_ms);
                measured.draw.extend(snapshot.last_render_draw_present_ms);
            } else {
                measured.within_budget +=
                    usize::from(ms(decoded_at - input.requested) <= latency_budget_ms);
            }
        }
    }

    let finished = Instant::now();
    measured_interval.finish(finished);
    quality_interval.finish(finished);
    ensure!(
        completed == input_count && pending.is_empty(),
        "encoder completed {completed}/{input_count} inputs"
    );
    capture.stop()?;
    let seconds = measured_interval.seconds();
    let elapsed_ms = seconds * 1000.0;
    let snapshot = present_target.as_ref().map(|t| t.renderer.snapshot());
    let actual_bitrate = measured.encoded_bytes as f64 * 8e-6 / seconds;
    let quality = quality_sampler.as_ref().map(QualitySampler::report);
    let stats = reassembler.stats();
    let decoded_frames = measured.decode.len();
    let presented_frames = measured.present.len();
    let expected_samples = quality_frames.div_ceil(quality_every);
    let passed = decoded_frames == frames
        && stats.completed_frames == input_count as u64
        && stats.rejected_fragments == 0
        && stats.expired_frames == 0
        && stats.evicted_frames == 0
        && stats.duplicate_fragments == 0
        && (present_target.is_none()
            || (presented_frames == frames
                && quality_presented == quality_frames
                && quality.as_ref().and_then(|q| q["sample_count"].as_u64())
                    == Some(expected_samples as u64)));
    let budget_met = measured.within_budget == frames;
    let capture_source_id = match source_hwnd {
        Some(hwnd) => format!("windows:window:0x{hwnd:x}"),
        None => monitor_device.unwrap_or_else(|| format!("windows:monitor:{monitor_index}")),
    };
    let mut report = report_metadata(memory, source);
    let counters = json!({
        "passed": passed, "budget_met": budget_met, "budget_ms": latency_budget_ms,
        "budget_boundary": if present_target.is_some() {"capture request to D3D11 Present API"} else {"capture request to NVDEC decode completion"},
        "capture_backend": "wgc", "capture_source_id": capture_source_id,
        "codec": codec.name, "width": encode_width, "height": encode_height,
        "native_even_source_size": native_dimensions,
        "target_fps": fps, "bitrate_bps": bitrate, "actual_bitrate_mbps": actual_bitrate,
        "payload_mbps_at_target_fps": measured.encoded_bytes as f64 * 8e-6 * f64::from(fps) / frames as f64,
        "warmup_frames": warmup, "warmup_presented_frames": warmup_presented, "sample_frames": frames,
        "decoded_frames": decoded_frames, "presented_frames": presented_frames,
        "skipped_present_frames": measured.skips.values().sum::<usize>(), "present_skip_reasons": measured.skips,
        "keyframes": measured.keyframes, "elapsed_ms": elapsed_ms,
        "capture_throughput_fps": frames as f64 / seconds, "source_fps": Value::Null,
        "measured_fps": decoded_frames as f64 / seconds,
        "frames_within_budget": measured.within_budget, "late_or_missing_frames": frames - measured.within_budget,
        "capture_policy": {"request":"paced WGC dequeue with cached-frame reuse on idle desktop",
            "first_frame_ms":first_frame_ms, "fresh_wgc_frames":measured.fresh, "reused_frames":frames-measured.fresh},
        "shared_encoder_input": shared_after.map(|after| json!({
            "direct_frames":after.direct_frames - shared_before.as_ref().map_or(0, |s| s.direct_frames),
            "copied_frames":after.copied_frames - shared_before.as_ref().map_or(0, |s| s.copied_frames),
            "last_fallback_reason":after.last_fallback_reason
        })),
        "present_target": snapshot.map(|s| json!({"mode":s.swap_chain_present_mode, "refresh_hz":s.display_refresh_hz,
            "allow_tearing":s.swap_chain_allow_tearing, "max_frame_latency":s.swap_chain_max_frame_latency,
            "client_size":[encode_width,encode_height], "visibility":"hidden independent full-size HWND", "boundary":"successful Present API event"})),
    });
    report
        .as_object_mut()
        .unwrap()
        .extend(counters.as_object().unwrap().clone());
    report["timing_ms"] = json!({
        "capture": describe(&measured.capture), "encode_call":describe(&measured.encode_call),
        "encode": describe(&measured.encode), "network": describe(&measured.network), "decode": describe(&measured.decode),
        "render_present":describe(&measured.render), "shared_resource":describe(&measured.resource), "draw_present":describe(&measured.draw),
        "capture_request_to_decode": describe(&measured.request_to_decode), "capture_request_to_present": describe(&measured.present),
        "capture_request_to_present_samples": measured.present,
        "fresh_capture_request_to_present": describe(&measured.fresh_present),
    });
    report["quality"] = json!(quality);
    if quality_frames > 0 {
        report["quality_pass"] = json!({"frames":quality_frames, "fresh_wgc_frames":quality_fresh,
            "presented_frames":quality_presented, "payload_bytes":quality_bytes,
            "actual_bitrate_mbps": quality_bytes as f64 * 8e-6 / quality_interval.seconds(),
            "payload_mbps_at_target_fps":quality_bytes as f64 * 8e-6 * f64::from(fps) / quality_frames as f64});
    }
    report["quic"] = json!({
        "requested_loopback_mtu": (mtu > 0).then_some(mtu), "effective_mtu":effective_mtu,
        "media_v3_datagrams":measured.sent, "sent_datagrams":measured.sent, "received_datagrams":measured.received,
        "access_unit_bytes":measured.encoded_bytes, "measured_completed_frames":decoded_frames,
        "reassembler":{"scope":"warmup + latency + quality passes","completed_frames":stats.completed_frames,
            "expired_frames":stats.expired_frames, "evicted_frames":stats.evicted_frames,
            "duplicate_fragments":stats.duplicate_fragments, "rejected_fragments":stats.rejected_fragments},
    });
    fs::write(&report_path, serde_json::to_vec_pretty(&report)?)?;
    println!("Loopback report written to {report_path}");
    ensure!(
        passed,
        "incomplete loopback or quality pass, see {report_path}"
    );
    ensure!(
        budget_met || report_only_enabled(),
        "latency budget missed, see {report_path}"
    );
    Ok(())
}

struct PendingInput {
    id: usize,
    tag: u64,
    requested: Instant,
    captured: Instant,
    fresh: bool,
    reference: Option<CapturedFrame>,
}

#[derive(Default)]
struct Measurements {
    capture: Vec<f64>,
    encode_call: Vec<f64>,
    encode: Vec<f64>,
    network: Vec<f64>,
    decode: Vec<f64>,
    request_to_decode: Vec<f64>,
    present: Vec<f64>,
    fresh_present: Vec<f64>,
    render: Vec<f64>,
    resource: Vec<f64>,
    draw: Vec<f64>,
    encoded_bytes: u64,
    keyframes: usize,
    sent: usize,
    received: usize,
    fresh: usize,
    within_budget: usize,
    skips: HashMap<String, usize>,
}

fn match_input(pending: &mut VecDeque<PendingInput>, tag: u64) -> Result<PendingInput> {
    let next = pending
        .front()
        .context("encoder emitted an extra access unit")?;
    ensure!(
        tag == next.tag,
        "encoder returned timestamp {tag} for input {} (expected {})",
        next.id,
        next.tag
    );
    Ok(pending.pop_front().unwrap())
}

#[derive(Default)]
struct FrameInterval {
    first: Option<Instant>,
    end: Option<Instant>,
}

impl FrameInterval {
    fn start(&mut self, time: Instant) {
        self.first.get_or_insert(time);
    }
    fn finish(&mut self, time: Instant) {
        self.end.get_or_insert(time);
    }
    fn seconds(&self) -> f64 {
        (self.end.unwrap() - self.first.unwrap())
            .as_secs_f64()
            .max(f64::EPSILON)
    }
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

async fn transfer_access_unit(
    pair: &QuinnDatagramPair,
    reassembler: &mut QuicMediaReassembler,
    codec: &CodecCase,
    id: u32,
    unit: &EncodedAccessUnit,
    mtu: usize,
) -> Result<(QuicMediaFrame, usize, usize)> {
    let packets = fragment_media_payload_v3(
        QuicMediaPayloadType::AccessUnit,
        codec.wire,
        codec.profile_id,
        id,
        unit.timestamp_us,
        unit.is_keyframe,
        &unit.bytes,
        mtu,
    )?;
    let expected = packets.len();
    let mut sent = 0;
    let mut received = 0;
    let exchange = async {
        let send = async {
            for packet in packets {
                pair.client.send_datagram_wait(packet).await?;
                sent += 1;
                // Even a large keyframe must give Quinn's local UDP driver time to drain.
                tokio::task::yield_now().await;
            }
            Ok::<_, mrd_transport_quic_quinn::QuinnTransportError>(())
        };
        let receive = async {
            loop {
                let packet = pair.server.read_datagram().await?;
                received += 1;
                if let Some(frame) = reassembler.push_datagram_owned(packet)? {
                    return Ok::<_, mrd_transport_quic_quinn::QuinnTransportError>(frame);
                }
            }
        };
        tokio::try_join!(send, receive)
    };
    let exchange = tokio::time::timeout(Duration::from_secs(2), exchange).await;
    let (_, frame) = exchange.map_err(|_| anyhow!(
        "QUIC frame {id} ({} bytes, MTU {mtu}) timed out: sent {sent}/{expected}, received {received}; {:?}",
        unit.bytes.len(), reassembler.stats()))??;
    ensure!(
        received == expected
            && sent == expected
            && frame.frame_id == id
            && frame.timestamp_us == unit.timestamp_us
            && frame.codec == codec.wire
            && frame.profile_id == codec.profile_id
            && frame.payload_type == QuicMediaPayloadType::AccessUnit
            && frame.is_keyframe() == unit.is_keyframe
            && frame.payload.len() == unit.bytes.len(),
        "invalid reassembled media for frame {id}"
    );
    Ok((frame, sent, received))
}

fn report_only_enabled() -> bool {
    env::var("MRD_WINDOWS_LOOPBACK_REPORT_ONLY").is_ok_and(|value| is_report_only_value(&value))
}

fn parse_env_usize(name: &str, default: usize) -> Result<usize> {
    env::var(name).map_or(Ok(default), |value| {
        value
            .parse::<usize>()
            .map_err(|error| anyhow!("parse {name}: {error}"))
    })
}

fn parse_env_u32(name: &str, default: u32) -> Result<u32> {
    env::var(name).map_or(Ok(default), |value| {
        value
            .parse::<u32>()
            .map_err(|error| anyhow!("parse {name}: {error}"))
    })
}

fn parse_hwnd(input: &str) -> Result<isize> {
    let value = input.trim().rsplit(':').next().unwrap_or(input).trim();
    let hwnd = if let Some(hex) = value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
    {
        isize::from_str_radix(hex, 16).context("parse hexadecimal HWND")?
    } else {
        value.parse::<isize>().context("parse decimal HWND")?
    };
    ensure!(hwnd > 0, "HWND must be positive");
    Ok(hwnd)
}

fn describe(values: &[f64]) -> Value {
    if values.is_empty() {
        return json!({"count": 0});
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let percentile = |percent: f64| sorted[((sorted.len() - 1) as f64 * percent).round() as usize];
    json!({
        "count": values.len(),
        "avg": values.iter().sum::<f64>() / values.len() as f64,
        "p50": percentile(0.50),
        "p95": percentile(0.95),
        "p99": percentile(0.99),
        "max": sorted[sorted.len() - 1],
    })
}

#[cfg(test)]
mod report_flag_tests {
    #[test]
    fn report_only_accepts_explicit_truthy_values() {
        for value in ["1", "true", "YES", " on "] {
            assert!(super::is_report_only_value(value));
        }
        for value in ["0", "false", "off", ""] {
            assert!(!super::is_report_only_value(value));
        }
    }
}

fn is_report_only_value(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

#[cfg(test)]
mod shared_loopback_report_tests {
    use super::*;

    #[test]
    fn delayed_encoder_output_keeps_its_original_capture_request() {
        let first = Instant::now();
        let second = first + Duration::from_millis(17);
        let mut pending: VecDeque<_> = [(first, 100), (second, 101)]
            .into_iter()
            .enumerate()
            .map(|(id, (requested, tag))| PendingInput {
                id,
                tag,
                requested,
                captured: requested,
                fresh: true,
                reference: None,
            })
            .collect();
        assert!(match_input(&mut pending, 101).is_err());
        let presented = second + Duration::from_millis(1);
        assert_eq!(
            ms(presented - match_input(&mut pending, 100).unwrap().requested),
            18.0
        );
        assert_eq!(
            ms(presented - match_input(&mut pending, 101).unwrap().requested),
            1.0
        );
        assert!(match_input(&mut pending, 101).is_err());
    }

    #[test]
    fn capture_source_parser_supports_window_and_primary_monitor() {
        assert_eq!(
            parse_capture_source_kind("window").expect("window source"),
            CaptureSourceKind::Window
        );
        assert_eq!(
            parse_capture_source_kind("monitor").expect("monitor source"),
            CaptureSourceKind::Monitor
        );
    }

    #[test]
    fn capture_source_parser_rejects_unknown_values() {
        let error = parse_capture_source_kind("desktop").expect_err("unknown source");
        assert!(error.to_string().contains("MRD_WINDOWS_LOOPBACK_SOURCE"));
    }

    #[test]
    fn shared_present_report_declares_present_boundary_and_quality_boundary() {
        let metadata = report_metadata(MemoryPath::SharedBoth, CaptureSourceKind::Monitor);

        assert_eq!(metadata["memory_path"], "shared_both");
        assert_eq!(metadata["source"], "monitor");
        assert_eq!(metadata["pipeline_boundary"], "D3D11 Present API");
        assert_eq!(
            metadata["quality_boundary"],
            "post-present sampled GPU readback in a separate pass"
        );
    }
}

#[cfg(test)]
mod shared_render_tests {
    use super::*;

    #[test]
    fn shared_nvdec_frame_conversion_keeps_plane_handles() {
        let decoded = mrd_decode_nvdec::NvdecDecodedFrame {
            width: 1920,
            height: 1080,
            data: mrd_decode_nvdec::NvdecDecodedFrameData::D3D11SharedNv12 {
                shared_handle_y: 41,
                shared_handle_uv: 42,
                width: 1920,
                height: 1080,
                lease: Some(mrd_pipeline_core::GpuFrameLease::from_arc(
                    std::sync::Arc::new(()),
                )),
            },
        };

        let rendered = decoded_frame_to_render_frame(&decoded);
        assert_eq!(rendered.width, 1920);
        assert_eq!(rendered.height, 1080);
        assert_eq!(rendered.shared_handles(), Some((41, 42)));
        assert!(rendered.is_shared_texture());
        assert_eq!(rendered.gpu_lease(), decoded.gpu_lease());
    }
}
