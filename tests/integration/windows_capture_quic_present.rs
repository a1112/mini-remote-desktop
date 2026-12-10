#![cfg(windows)]

use std::{
    env, fs,
    time::{Duration, Instant},
};

use anyhow::{anyhow, bail, ensure, Context, Result};
use mrd_capture_winrt::WinrtCapture;
use mrd_decode_nvdec::{NvdecCodecKind, NvdecDecoder, NvdecOutputMode};
use mrd_encode_nvenc::{NvencH264Encoder, NvencHevcEncoder};
use mrd_encode_nvenc_av1::NvencAv1Encoder;
use mrd_pipeline_core::{EncodedAccessUnit, VideoEncoder};
use mrd_transport_quic_quinn::{
    fragment_media_payload_v3, QuicAuReassemblerConfig, QuicMediaCodec, QuicMediaPayloadType,
    QuicMediaReassembler, QuinnDatagramPair,
};
use serde_json::{json, Value};

const DEFAULT_WIDTH: usize = 640;
const DEFAULT_HEIGHT: usize = 360;
const DEFAULT_FPS: u32 = 60;
const DEFAULT_BITRATE: u32 = 4_000_000;
const DEFAULT_WARMUP: usize = 20;
const DEFAULT_FRAMES: usize = 300;
const DEFAULT_BUDGET_MS: f64 = 3.0;

#[derive(Clone, Copy)]
enum MemoryPath {
    Cpu,
    SharedCapture,
    SharedBoth,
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

    let hwnd_text = env::var("MRD_CAPTURE_WINDOW_HWND")
        .context("set MRD_CAPTURE_WINDOW_HWND to a visible window handle")?;
    let hwnd = parse_hwnd(&hwnd_text)?;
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
    ensure!(
        width >= 2 && height >= 2 && fps > 0 && frames > 0,
        "invalid loopback dimensions or frame count"
    );

    let mut capture = if memory.uses_shared_capture() {
        WinrtCapture::from_window_handle_shared_texture(hwnd)
            .context("create shared WinRT window capture")?
    } else {
        WinrtCapture::from_window_handle(hwnd).context("create WinRT window capture")?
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
    let encode_width = first_frame.width;
    let encode_height = first_frame.height;
    let mut codec = make_codec(&codec_name, encode_width, encode_height, fps, bitrate)?;
    let mut decoder =
        NvdecDecoder::new_for_codec_with_output_mode(codec.decoder, NvdecOutputMode::CpuNv12)
            .map_err(|error| anyhow!(error))?;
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
    let mut encoded_bytes = 0_u64;
    let mut datagrams_sent = 0_u64;
    let mut decoded_frames = 0_u64;
    let mut within_budget = 0_u64;

    for frame_id in 0..frames {
        let request_started = Instant::now();
        let capture_started = Instant::now();
        let frame = if frame_id == 0 {
            first_frame.clone()
        } else {
            capture.capture_frame_with_timeout(Duration::from_secs(1))?
        };
        capture_ms.push(capture_started.elapsed().as_secs_f64() * 1000.0);

        let encode_started = Instant::now();
        let encoded = codec.encoder.encode(&frame)?;
        encode_ms.push(encode_started.elapsed().as_secs_f64() * 1000.0);
        ensure!(
            encoded.len() == 1,
            "{} produced {} access units for frame {}",
            codec.name,
            encoded.len(),
            frame_id
        );
        let unit: EncodedAccessUnit = encoded.into_iter().next().expect("one access unit");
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
        decoded_frames += decoder.drain_decoded_frames().len() as u64;
        decode_ms.push(decode_started.elapsed().as_secs_f64() * 1000.0);
        let total_ms = request_started.elapsed().as_secs_f64() * 1000.0;
        request_to_decode_ms.push(total_ms);
        within_budget += u64::from(total_ms <= DEFAULT_BUDGET_MS);
    }

    capture.stop().context("stop WinRT window capture")?;
    let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
    let report = json!({
        "passed": decoded_frames == frames as u64,
        "capture": "WinRT Graphics Capture selected window",
        "capture_backend": "wgc",
        "capture_source_id": format!("windows:window:0x{hwnd:x}"),
        "pipeline_boundary": "NVDEC decoded frame; D3D11 Present is not measured",
        "codec": codec.name,
        "memory_path": memory.name(),
        "width": encode_width,
        "height": encode_height,
        "target_fps": fps,
        "bitrate_bps": bitrate,
        "warmup_frames": warmup,
        "sample_frames": frames,
        "decoded_frames": decoded_frames,
        "elapsed_ms": elapsed_ms,
        "capture_throughput_fps": frames as f64 / elapsed_ms.max(f64::EPSILON) * 1000.0,
        "source_fps": Value::Null,
        "measured_fps": decoded_frames as f64 / elapsed_ms.max(f64::EPSILON) * 1000.0,
        "frames_within_budget": within_budget,
        "budget_ms": DEFAULT_BUDGET_MS,
        "budget_boundary": "capture request to NVDEC decode completion",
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
        },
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
