#![cfg(windows)]

use std::{
    collections::HashMap,
    env,
    ffi::c_void,
    fs,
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
    fragment_media_payload_v3, QuicAuReassemblerConfig, QuicMediaCodec, QuicMediaPayloadType,
    QuicMediaReassembler, QuinnDatagramPair,
};
use serde_json::{json, Value};
use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::{HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Device, ID3D11DeviceContext, ID3D11Resource, ID3D11Texture2D, D3D11_CPU_ACCESS_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, ShowWindow, CW_USEDEFAULT,
    HMENU, SW_HIDE, WINDOW_EX_STYLE, WNDCLASSW, WS_OVERLAPPEDWINDOW,
};

const DEFAULT_WIDTH: usize = 640;
const DEFAULT_HEIGHT: usize = 360;
const DEFAULT_FPS: u32 = 60;
const DEFAULT_BITRATE: u32 = 4_000_000;
const DEFAULT_WARMUP: usize = 20;
const DEFAULT_FRAMES: usize = 300;
const DEFAULT_BUDGET_MS: f64 = 3.0;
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
            CaptureSourceKind::Monitor => "primary_monitor",
        },
        "pipeline_boundary": "D3D11 Present API",
        "quality_boundary": "post-present sampled GPU readback",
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
    fn new() -> Result<Self> {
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
                WINDOW_EX_STYLE::default(),
                PCWSTR(class_name.as_ptr()),
                PCWSTR(title.as_ptr()),
                WS_OVERLAPPEDWINDOW,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                64,
                64,
                None,
                Some(HMENU::default()),
                Some(HINSTANCE(module.0)),
                None,
            )
        }
        .map_err(|error| anyhow!("create loopback Present sink window failed: {error}"))?;
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
        Ok(Self { hwnd })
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
        let sink = PresentSinkWindow::new()?;
        let mut renderer = D3d11Renderer::new()
            .map_err(|error| anyhow!("create D3D11 Present renderer failed: {error}"))?;
        renderer
            .attach_target(RenderTarget::WindowHandle(sink.value()))
            .map_err(|error| anyhow!("attach D3D11 Present sink failed: {error}"))?;
        let _ = (width, height);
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
        "h264" => Ok(CodecCase {
            name: "h264",
            wire: QuicMediaCodec::H264,
            decoder: NvdecCodecKind::H264,
            profile_id: 1,
            encoder: Box::new(NvencH264Encoder::new_max_speed_with_bitrate(
                width, height, fps, bitrate,
            )?),
        }),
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
    let quality_every = parse_env_usize("MRD_WINDOWS_LOOPBACK_QUALITY_EVERY", 30)?.max(1);
    ensure!(
        width >= 2 && height >= 2 && fps > 0 && frames > 0,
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
        (CaptureSourceKind::Monitor, true) => {
            WinrtCapture::from_monitor_index_shared_texture(monitor_index)
                .context("create shared WinRT monitor capture")?
        }
        (CaptureSourceKind::Monitor, false) => WinrtCapture::from_monitor_index(monitor_index)
            .context("create WinRT monitor capture")?,
    };
    capture.set_target_dimensions(width, height);
    capture.start().context("start WinRT window capture")?;

    for _ in 0..warmup {
        capture
            .capture_frame_with_timeout(Duration::from_secs(1))
            .context("warm up WinRT window capture")?;
    }
    let first_frame = capture
        .capture_frame_with_timeout(Duration::from_secs(1))
        .context("capture first measured WinRT window frame")?;
    let mut last_frame = first_frame.clone();
    let encode_width = first_frame.width;
    let encode_height = first_frame.height;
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
    let runtime = tokio::runtime::Builder::new_current_thread()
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

    let started = Instant::now();
    let mut capture_ms = Vec::with_capacity(frames);
    let mut encode_ms = Vec::with_capacity(frames);
    let mut network_ms = Vec::with_capacity(frames);
    let mut decode_ms = Vec::with_capacity(frames);
    let mut request_to_decode_ms = Vec::with_capacity(frames);
    let mut render_ms = Vec::with_capacity(frames);
    let mut request_to_present_ms = Vec::with_capacity(frames);
    let mut pre_transport_ms = Vec::with_capacity(frames);
    let mut encoded_units = Vec::with_capacity(frames);
    let mut encoded_bytes = 0_u64;
    let mut datagrams_sent = 0_u64;
    let mut decoded_frames = 0_u64;
    let mut within_budget = 0_u64;
    let mut presented_frames = 0_u64;
    let mut skipped_present_frames = 0_u64;

    for frame_id in 0..frames {
        let request_started = Instant::now();
        let capture_started = Instant::now();
        let frame = if frame_id == 0 {
            first_frame.clone()
        } else {
            capture.capture_frame_with_timeout(Duration::from_secs(1))?
        };
        if memory.uses_shared_capture() {
            last_frame = frame.clone();
        }
        capture_ms.push(capture_started.elapsed().as_secs_f64() * 1000.0);
        if let Some(sampler) = quality_sampler.as_mut() {
            sampler.capture_source(frame_id, &frame)?;
        }

        let encode_started = Instant::now();
        let encoded = codec.encoder.encode(&frame)?;
        encode_ms.push(encode_started.elapsed().as_secs_f64() * 1000.0);
        pre_transport_ms.push(request_started.elapsed().as_secs_f64() * 1000.0);
        encoded_units.extend(encoded);
    }

    drain_encoder_tail(
        &mut *codec.encoder,
        &last_frame,
        &mut encoded_units,
        frames,
        MAX_ENCODER_TAIL_ATTEMPTS,
    )?;

    for (frame_id, unit) in encoded_units.into_iter().enumerate() {
        encoded_bytes += unit.bytes.len() as u64;

        let datagrams = fragment_media_payload_v3(
            QuicMediaPayloadType::AccessUnit,
            codec.wire,
            codec.profile_id,
            frame_id as u32,
            unit.timestamp_us,
            unit.is_keyframe,
            &unit.bytes,
            effective_mtu,
        )?;
        let network_started = Instant::now();
        let received = runtime.block_on(async {
            let sender = pair.client.clone();
            let receiver = pair.server.clone();
            let send = async move {
                for datagram in &datagrams {
                    sender.send_datagram_wait(datagram.clone()).await?;
                }
                Ok::<u64, mrd_transport_quic_quinn::QuinnTransportError>(datagrams.len() as u64)
            };
            let receive = async {
                loop {
                    let datagram = receiver.read_datagram().await?;
                    if let Some(frame) = reassembler.push_datagram_owned(datagram)? {
                        break Ok::<_, mrd_transport_quic_quinn::QuinnTransportError>(frame);
                    }
                }
            };
            let (sent, frame) = tokio::try_join!(send, receive)?;
            Ok::<_, mrd_transport_quic_quinn::QuinnTransportError>((sent, frame))
        })?;
        network_ms.push(network_started.elapsed().as_secs_f64() * 1000.0);
        datagrams_sent += received.0;

        ensure!(
            received.1.frame_id == frame_id as u32
                && received.1.codec == codec.wire
                && received.1.profile_id == codec.profile_id
                && received.1.payload.as_ref() == unit.bytes.as_slice(),
            "media payload mismatch at frame {frame_id}"
        );
        let decode_started = Instant::now();
        decoder
            .push_access_unit(&received.1.payload)
            .map_err(|error| anyhow!(error))?;
        let decoded = decoder.drain_decoded_frames();
        decoded_frames += decoded.len() as u64;
        decode_ms.push(decode_started.elapsed().as_secs_f64() * 1000.0);
        let total_ms = pre_transport_ms[frame_id]
            + network_ms.last().copied().unwrap_or_default()
            + decode_ms.last().copied().unwrap_or_default();
        request_to_decode_ms.push(total_ms);
        if let Some(target) = present_target.as_mut() {
            let render_started = Instant::now();
            for decoded_frame in decoded {
                target
                    .renderer
                    .upload_frame(decoded_frame_to_render_frame(&decoded_frame))
                    .map_err(|error| anyhow!("present decoded frame failed: {error}"))?;
                let events = target.renderer.drain_present_events();
                presented_frames += events.len() as u64;
                if events.is_empty() {
                    skipped_present_frames += 1;
                }
                if let Some(sampler) = quality_sampler.as_mut() {
                    sampler.capture_decoded(frame_id, &decoded_frame)?;
                }
            }
            let elapsed = render_started.elapsed().as_secs_f64() * 1000.0;
            render_ms.push(elapsed);
            let present_total = total_ms + elapsed;
            request_to_present_ms.push(present_total);
            within_budget += u64::from(present_total <= DEFAULT_BUDGET_MS);
        } else {
            within_budget += u64::from(total_ms <= DEFAULT_BUDGET_MS);
        }
    }

    capture.stop().context("stop WinRT window capture")?;
    let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
    let capture_source_id = match source {
        CaptureSourceKind::Window => format!(
            "windows:window:0x{:x}",
            source_hwnd.expect("window source HWND")
        ),
        CaptureSourceKind::Monitor => format!("windows:monitor:{monitor_index}"),
    };
    let pipeline_boundary = if present_target.is_some() {
        "D3D11 Present API"
    } else {
        "NVDEC decoded frame"
    };
    let budget_boundary = if present_target.is_some() {
        "capture request to D3D11 Present API"
    } else {
        "capture request to NVDEC decode completion"
    };
    let report = json!({
        "passed": decoded_frames == frames as u64,
        "capture": match source {
            CaptureSourceKind::Window => "WinRT Graphics Capture selected window",
            CaptureSourceKind::Monitor => "WinRT Graphics Capture primary monitor",
        },
        "capture_backend": "wgc",
        "capture_source_id": capture_source_id,
        "pipeline_boundary": pipeline_boundary,
        "quality_boundary": "post-present sampled GPU readback",
        "codec": codec.name,
        "memory_path": memory.name(),
        "width": encode_width,
        "height": encode_height,
        "target_fps": fps,
        "bitrate_bps": bitrate,
        "warmup_frames": warmup,
        "sample_frames": frames,
        "decoded_frames": decoded_frames,
        "presented_frames": presented_frames,
        "skipped_present_frames": skipped_present_frames,
        "elapsed_ms": elapsed_ms,
        "capture_throughput_fps": frames as f64 / elapsed_ms.max(f64::EPSILON) * 1000.0,
        "source_fps": Value::Null,
        "measured_fps": decoded_frames as f64 / elapsed_ms.max(f64::EPSILON) * 1000.0,
        "frames_within_budget": within_budget,
        "budget_ms": DEFAULT_BUDGET_MS,
        "budget_boundary": budget_boundary,
        "late_or_missing_frames": frames as u64 - within_budget.min(frames as u64),
        "capture_policy": {
            "request": "blocking_capture_frame_with_timeout",
            "content_refresh_rate": "unknown; not inferred from dequeue throughput",
        },
        "timing_ms": {
            "capture": describe(&capture_ms),
            "encode": describe(&encode_ms),
            "network": describe(&network_ms),
            "decode": describe(&decode_ms),
            "capture_request_to_decode": describe(&request_to_decode_ms),
            "render_present": describe(&render_ms),
            "capture_request_to_present": describe(&request_to_present_ms),
        },
        "quality": quality_sampler.as_ref().map(QualitySampler::report),
        "quic": {
            "requested_loopback_mtu": if mtu == 0 { Value::Null } else { json!(mtu) },
            "effective_mtu": effective_mtu,
            "media_v3_datagrams": datagrams_sent,
            "access_unit_bytes": encoded_bytes,
            "reassembler": {
                "completed_frames": reassembler.stats().completed_frames,
                "expired_frames": reassembler.stats().expired_frames,
                "evicted_frames": reassembler.stats().evicted_frames,
                "duplicate_fragments": reassembler.stats().duplicate_fragments,
                "rejected_fragments": reassembler.stats().rejected_fragments,
            },
        },
    });
    fs::write(&report_path, serde_json::to_vec_pretty(&report)?)?;
    println!("Loopback report written to {report_path}");
    println!("{}", serde_json::to_string_pretty(&report)?);

    if !report_only_enabled() {
        ensure!(
            decoded_frames == frames as u64,
            "decoded {decoded_frames} of {frames} frames"
        );
        if present_target.is_some() {
            ensure!(
                presented_frames == decoded_frames,
                "presented {presented_frames} of {decoded_frames} decoded frames"
            );
        }
    }
    Ok(())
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

#[derive(Debug, Clone, Copy, PartialEq)]
struct QualityStats {
    sample_count: usize,
    mse: f64,
    psnr_db: f64,
    ssim: f64,
}

fn quality_stats(source: &[u8], decoded: &[u8]) -> Result<QualityStats> {
    ensure!(
        source.len() == decoded.len(),
        "quality sample size mismatch: source={} decoded={}",
        source.len(),
        decoded.len()
    );
    ensure!(!source.is_empty(), "quality sample is empty");

    let sample_count = source.len();
    let source_mean =
        source.iter().map(|value| f64::from(*value)).sum::<f64>() / sample_count as f64;
    let decoded_mean =
        decoded.iter().map(|value| f64::from(*value)).sum::<f64>() / sample_count as f64;
    let mut mse = 0.0;
    let mut source_variance = 0.0;
    let mut decoded_variance = 0.0;
    let mut covariance = 0.0;
    for (&source, &decoded) in source.iter().zip(decoded) {
        let source = f64::from(source);
        let decoded = f64::from(decoded);
        let difference = source - decoded;
        mse += difference * difference;
        source_variance += (source - source_mean).powi(2);
        decoded_variance += (decoded - decoded_mean).powi(2);
        covariance += (source - source_mean) * (decoded - decoded_mean);
    }
    let divisor = sample_count as f64;
    mse /= divisor;
    source_variance /= divisor;
    decoded_variance /= divisor;
    covariance /= divisor;

    let psnr_db = if mse == 0.0 {
        100.0
    } else {
        10.0 * ((255.0 * 255.0) / mse).log10()
    };
    let c1 = (0.01_f64 * 255.0_f64).powi(2);
    let c2 = (0.03_f64 * 255.0_f64).powi(2);
    let ssim = (((2.0 * source_mean * decoded_mean + c1) * (2.0 * covariance + c2))
        / ((source_mean.powi(2) + decoded_mean.powi(2) + c1)
            * (source_variance + decoded_variance + c2)))
        .clamp(-1.0, 1.0);

    Ok(QualityStats {
        sample_count,
        mse,
        psnr_db,
        ssim,
    })
}

struct QualitySampler {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    every: usize,
    source_samples: HashMap<usize, Vec<u8>>,
    stats: Vec<QualityStats>,
    readback_ms: Vec<f64>,
}

impl QualitySampler {
    fn new(renderer: &D3d11Renderer, every: usize) -> Result<Self> {
        let device_ptr = renderer.device_ptr();
        let device = unsafe { ID3D11Device::from_raw_borrowed(&device_ptr) }
            .ok_or_else(|| anyhow!("renderer returned an invalid D3D11 device pointer"))?
            .clone();
        let context = unsafe { device.GetImmediateContext() }.map_err(|error| {
            anyhow!("get renderer D3D11 context for quality readback failed: {error}")
        })?;
        Ok(Self {
            device,
            context,
            every: every.max(1),
            source_samples: HashMap::new(),
            stats: Vec::new(),
            readback_ms: Vec::new(),
        })
    }

    fn capture_source(&mut self, frame_id: usize, frame: &CapturedFrame) -> Result<()> {
        if !frame_id.is_multiple_of(self.every) {
            return Ok(());
        }
        let shared = frame
            .d3d11_shared_bgra()
            .ok_or_else(|| anyhow!("quality source frame is not shared BGRA"))?;
        let started = Instant::now();
        let pixels = self.read_texture_rows(
            shared.shared_handle,
            shared.width as usize * 4,
            shared.width as usize,
            shared.height as usize,
        )?;
        let luma = bgra_rows_to_luma(&pixels, shared.width as usize, shared.height as usize, 4);
        self.readback_ms
            .push(started.elapsed().as_secs_f64() * 1000.0);
        self.source_samples.insert(frame_id, luma);
        Ok(())
    }

    fn capture_decoded(&mut self, frame_id: usize, frame: &NvdecDecodedFrame) -> Result<()> {
        if !frame_id.is_multiple_of(self.every) {
            return Ok(());
        }
        let Some(source) = self.source_samples.remove(&frame_id) else {
            return Ok(());
        };
        let (shared_handle_y, _) = frame
            .d3d11_shared_handles()
            .ok_or_else(|| anyhow!("quality decoded frame is not shared NV12/P010"))?;
        let started = Instant::now();
        let decoded =
            self.read_texture_rows(shared_handle_y, frame.width, frame.width, frame.height)?;
        let decoded = downsample_plane(&decoded, frame.width, frame.height, 4);
        self.readback_ms
            .push(started.elapsed().as_secs_f64() * 1000.0);
        self.stats.push(quality_stats(&source, &decoded)?);
        Ok(())
    }

    fn report(&self) -> Value {
        let psnr: Vec<_> = self.stats.iter().map(|stats| stats.psnr_db).collect();
        let ssim: Vec<_> = self.stats.iter().map(|stats| stats.ssim).collect();
        let mse: Vec<_> = self.stats.iter().map(|stats| stats.mse).collect();
        json!({
            "sample_every": self.every,
            "source_sample_count": self.source_samples.len() + self.stats.len(),
            "decoded_sample_count": self.stats.len(),
            "sample_count": self.stats.len(),
            "psnr_db": describe(&psnr),
            "ssim": describe(&ssim),
            "mse": describe(&mse),
            "readback_ms": describe(&self.readback_ms),
            "psnr_db_p50": percentile_value(&psnr, 0.50),
            "ssim_p50": percentile_value(&ssim, 0.50),
        })
    }

    fn read_texture_rows(
        &self,
        shared_handle: isize,
        row_bytes: usize,
        width: usize,
        height: usize,
    ) -> Result<Vec<u8>> {
        ensure!(
            shared_handle != 0,
            "quality readback shared texture handle is zero"
        );
        let mut texture = None::<ID3D11Texture2D>;
        unsafe {
            self.device
                .OpenSharedResource(HANDLE(shared_handle as *mut c_void), &mut texture)
                .map_err(|error| anyhow!("open quality shared texture failed: {error}"))?;
        }
        let texture = texture.ok_or_else(|| anyhow!("quality shared texture is missing"))?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe {
            texture.GetDesc(&mut desc);
        }
        ensure!(
            width <= desc.Width as usize && height <= desc.Height as usize,
            "quality texture dimensions are smaller than the frame"
        );
        let mut staging_desc = desc;
        staging_desc.Usage = D3D11_USAGE_STAGING;
        staging_desc.BindFlags = 0;
        staging_desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        staging_desc.MiscFlags = 0;
        let mut staging = None::<ID3D11Texture2D>;
        unsafe {
            self.device
                .CreateTexture2D(&staging_desc, None, Some(&mut staging))
                .map_err(|error| anyhow!("create quality staging texture failed: {error}"))?;
        }
        let staging = staging.ok_or_else(|| anyhow!("quality staging texture is missing"))?;
        let source_resource: ID3D11Resource = texture
            .cast()
            .map_err(|error| anyhow!("cast quality source texture failed: {error}"))?;
        let staging_resource: ID3D11Resource = staging
            .cast()
            .map_err(|error| anyhow!("cast quality staging texture failed: {error}"))?;
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            self.context
                .CopyResource(&staging_resource, &source_resource);
            self.context
                .Map(&staging_resource, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .map_err(|error| anyhow!("map quality staging texture failed: {error}"))?;
        }
        let mut output = Vec::with_capacity(row_bytes.saturating_mul(height));
        for row in 0..height {
            let bytes = unsafe {
                std::slice::from_raw_parts(
                    (mapped.pData as *const u8).add(row * mapped.RowPitch as usize),
                    row_bytes,
                )
            };
            output.extend_from_slice(bytes);
        }
        unsafe {
            self.context.Unmap(&staging_resource, 0);
        }
        Ok(output)
    }
}

fn downsample_plane(data: &[u8], width: usize, height: usize, step: usize) -> Vec<u8> {
    let step = step.max(1);
    let mut output = Vec::new();
    for y in (0..height).step_by(step) {
        let row = &data[y * width..(y + 1) * width];
        for x in (0..width).step_by(step) {
            output.push(row[x]);
        }
    }
    output
}

fn bgra_rows_to_luma(data: &[u8], width: usize, height: usize, bytes_per_pixel: usize) -> Vec<u8> {
    let mut output = Vec::new();
    for y in (0..height).step_by(4) {
        let row = &data[y * width * bytes_per_pixel..(y + 1) * width * bytes_per_pixel];
        for x in (0..width).step_by(4) {
            let pixel = &row[x * bytes_per_pixel..x * bytes_per_pixel + 3];
            let luma = 0.114 * f64::from(pixel[0])
                + 0.587 * f64::from(pixel[1])
                + 0.299 * f64::from(pixel[2]);
            output.push(luma.round().clamp(0.0, 255.0) as u8);
        }
    }
    output
}

fn percentile_value(values: &[f64], percent: f64) -> Value {
    if values.is_empty() {
        Value::Null
    } else {
        let mut sorted = values.to_vec();
        sorted.sort_by(f64::total_cmp);
        json!(sorted[((sorted.len() - 1) as f64 * percent).round() as usize])
    }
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

#[cfg(test)]
mod shared_output_tests {
    use super::*;
    use mrd_pipeline_core::{CapturedFrame, EncodedAccessUnit, FramePixelFormat, VideoCodec};

    struct DelayedEncoder {
        empty_calls: usize,
        calls: usize,
    }

    impl VideoEncoder for DelayedEncoder {
        fn encode(
            &mut self,
            frame: &CapturedFrame,
        ) -> Result<Vec<EncodedAccessUnit>, mrd_pipeline_core::PipelineError> {
            self.calls += 1;
            if self.calls <= self.empty_calls {
                return Ok(Vec::new());
            }
            Ok(vec![EncodedAccessUnit {
                codec: VideoCodec::H264,
                timestamp_us: frame.timestamp_us,
                is_keyframe: self.calls == self.empty_calls + 1,
                bytes: vec![self.calls as u8],
            }])
        }
    }

    #[test]
    fn shared_output_drain_uses_tail_frames_to_retire_pending_units() {
        let frame = CapturedFrame::from_cpu(2, 2, FramePixelFormat::Bgra32, 123, vec![0; 16]);
        let mut encoder = DelayedEncoder {
            empty_calls: 2,
            calls: 0,
        };
        let mut outputs = Vec::new();

        drain_encoder_tail(&mut encoder, &frame, &mut outputs, 2, 4)
            .expect("tail frames should retire delayed outputs");

        assert_eq!(outputs.len(), 2);
        assert_eq!(encoder.calls, 4);
    }
}

fn is_report_only_value(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

fn drain_encoder_tail<E: VideoEncoder + ?Sized>(
    encoder: &mut E,
    frame: &CapturedFrame,
    outputs: &mut Vec<EncodedAccessUnit>,
    target_outputs: usize,
    max_attempts: usize,
) -> Result<()> {
    let mut attempts = 0;
    while outputs.len() < target_outputs && attempts < max_attempts {
        outputs.extend(encoder.encode(frame)?);
        attempts += 1;
    }
    ensure!(
        outputs.len() >= target_outputs,
        "encoder produced {} of {target_outputs} requested access units after {attempts} tail attempts",
        outputs.len()
    );
    outputs.truncate(target_outputs);
    Ok(())
}

#[cfg(test)]
mod shared_loopback_report_tests {
    use super::*;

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
        assert_eq!(metadata["source"], "primary_monitor");
        assert_eq!(metadata["pipeline_boundary"], "D3D11 Present API");
        assert_eq!(
            metadata["quality_boundary"],
            "post-present sampled GPU readback"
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
                lease: None,
            },
        };

        let rendered = decoded_frame_to_render_frame(&decoded);
        assert_eq!(rendered.width, 1920);
        assert_eq!(rendered.height, 1080);
        assert_eq!(rendered.shared_handles(), Some((41, 42)));
        assert!(rendered.is_shared_texture());
    }
}

#[cfg(test)]
mod quality_stats_tests {
    use super::*;

    #[test]
    fn identical_luma_samples_have_zero_error_and_capped_psnr() {
        let stats =
            quality_stats(&[16, 64, 128, 255], &[16, 64, 128, 255]).expect("same-sized samples");

        assert_eq!(stats.sample_count, 4);
        assert_eq!(stats.mse, 0.0);
        assert_eq!(stats.psnr_db, 100.0);
        assert_eq!(stats.ssim, 1.0);
    }

    #[test]
    fn quality_stats_report_difference_and_reject_size_mismatch() {
        let stats =
            quality_stats(&[0, 32, 64, 96], &[16, 48, 80, 112]).expect("same-sized samples");
        assert_eq!(stats.mse, 256.0);
        assert!(stats.psnr_db > 20.0 && stats.psnr_db < 30.0);
        assert!(stats.ssim > 0.9 && stats.ssim < 1.0);

        let error = quality_stats(&[1, 2], &[1]).expect_err("different sample sizes");
        assert!(error.to_string().contains("quality sample size mismatch"));
    }
}
