#![cfg(target_os = "macos")]

use anyhow::{ensure, Context, Result};
use mrd_capture_api::{capture_api, MacosSource};
use mrd_kernel::BackendSource;
use mrd_media_codec_api::{Encoder, HardwareCodecApi};
use mrd_pipeline_core::{CapturedFrame, ColorMode, FrameCapture, FramePixelFormat};
use mrd_plugin_api::CapabilityTable;
use serde_json::{json, Value};
use std::{
    hint::black_box,
    thread,
    time::{Duration, Instant},
};

fn setting(name: &str, default: u64) -> Result<Duration> {
    let seconds = match std::env::var(name) {
        Ok(value) => value
            .parse::<u64>()
            .with_context(|| format!("invalid {name}"))?,
        Err(std::env::VarError::NotPresent) => default,
        Err(error) => return Err(error.into()),
    };
    ensure!(
        (1..=120).contains(&seconds),
        "{name} must be between 1 and 120 seconds"
    );
    Ok(Duration::from_secs(seconds))
}

fn require_performance_mode() -> Result<(Duration, Duration)> {
    ensure!(
        std::env::var("MRD_PERF").as_deref() == Ok("1"),
        "select MRD_PERF=1"
    );
    Ok((
        setting("MRD_PERF_WARMUP_SECS", 2)?,
        setting("MRD_PERF_SAMPLE_SECS", 8)?,
    ))
}

fn metric(name: &str, value: impl Into<Value>, unit: &str, direction: &str) -> Value {
    json!({"name": name, "value": value.into(), "unit": unit, "direction": direction})
}

fn latency(prefix: &str, samples: &mut [f64]) -> Vec<Value> {
    if samples.is_empty() {
        return Vec::new();
    }
    samples.sort_unstable_by(f64::total_cmp);
    [50, 95, 99]
        .into_iter()
        .map(|p| {
            let rank = (samples.len() * p).div_ceil(100);
            metric(&format!("{prefix}_p{p}"), samples[rank - 1], "ms", "lower")
        })
        .collect()
}

fn emit(scenario: &str, metrics: Vec<Value>, context: Value) {
    println!(
        "MRD_PERF_RESULT {}",
        json!({"scenario":scenario,"metrics":metrics,"context":context})
    );
}

#[test]
#[ignore = "measures signature verification, image mapping and ABI lookup"]
fn signed_backend_load_performance() -> Result<()> {
    require_performance_mode()?;
    let start = Instant::now();
    let source = BackendSource::Installed;
    black_box(source.kernel()?);
    emit(
        "loader.catalog",
        vec![metric(
            "verify_open",
            millis(start.elapsed()),
            "ms",
            "lower",
        )],
        json!({"scope": "one fresh test process, operating system file cache may be warm"}),
    );
    load::<mrd_capture_api::CaptureApi>(&source)?;
    load::<mrd_input::InputCapability>(&source)?;
    load::<mrd_audio::AudioCapability>(&source)?;
    load::<HardwareCodecApi>(&source)?;
    load::<mrd_transport_api::TransportBackend>(&source)?;
    let start = Instant::now();
    black_box(source.kernel()?.load("openh264")?);
    emit(
        "loader.openh264",
        vec![metric(
            "verify_map_query",
            millis(start.elapsed()),
            "ms",
            "lower",
        )],
        json!({}),
    );
    Ok(())
}

fn load<T: CapabilityTable>(source: &BackendSource) -> Result<()> {
    let start = Instant::now();
    black_box(source.capability::<T>(T::ID, T::ROLE)?);
    let cold = millis(start.elapsed());
    let start = Instant::now();
    for _ in 0..1000 {
        black_box(source.capability::<T>(T::ID, T::ROLE)?);
    }
    emit(
        &format!("loader.{}", T::ID),
        vec![
            metric("verify_map_query", cold, "ms", "lower"),
            metric(
                "cached_query_mean",
                start.elapsed().as_nanos() as f64 / 1000.0,
                "ns",
                "lower",
            ),
        ],
        json!({"cached_queries":1000}),
    );
    Ok(())
}

#[test]
#[ignore = "measures the signed native capture image"]
fn signed_capture_performance() -> Result<()> {
    let (warmup, sample) = require_performance_mode()?;
    let api = capture_api(&BackendSource::Installed)?;
    for (label, w, h) in [("1080p", 1920, 1080), ("2160p", 3840, 2160)] {
        let opening = Instant::now();
        let mut capture = (api.open_synthetic_cv)(w, h)?;
        let open_ms = millis(opening.elapsed());
        let mut metrics = capture_window(capture.as_mut(), warmup, sample, None)?;
        metrics.push(metric("capture_open", open_ms, "ms", "lower"));
        emit(
            &format!("capture.macos.synthetic.{label}"),
            metrics,
            json!({
                "width": w, "height": h, "source": "generated NV12 CVPixelBuffer with changing luma",
                "pace": "unpaced", "warmup_secs": warmup.as_secs(),
            }),
        );
    }
    if let Ok(source_id) = std::env::var("MRD_PERF_DISPLAY_SOURCE") {
        let scenario = "capture.macos.display.1080p60";
        if !(api.permission_granted)() {
            println!("MRD_PERF_SKIP {scenario}: Screen Recording permission is unavailable");
            return Ok(());
        }
        if !(api.list_sources)()?
            .iter()
            .any(|source| source.id == source_id && source.source_kind == "display")
        {
            println!("MRD_PERF_SKIP {scenario}: selected local display is absent");
            return Ok(());
        }
        let hex = source_id
            .strip_prefix("macos:display:0x")
            .context("expected a macOS display ID")?;
        let display_id = u32::from_str_radix(hex, 16)?;
        let opening = Instant::now();
        let mut capture = (api.open)(MacosSource::Display { display_id })?;
        capture.set_target_dimensions(1920, 1080);
        capture.set_target_fps(60);
        let (width, height) = capture.dimensions();
        let open_ms = millis(opening.elapsed());
        let mut metrics = capture_window(
            capture.as_mut(),
            warmup,
            sample,
            Some(Duration::from_secs_f64(1.0 / 60.0)),
        )?;
        metrics.push(metric("capture_open", open_ms, "ms", "lower"));
        emit(
            scenario,
            metrics,
            json!({"source":source_id,"width":width,"height":height,
            "request_width":1920,"request_height":1080,"request_fps":60,"warmup_secs":warmup.as_secs()}),
        );
    }
    Ok(())
}

fn capture_window(
    capture: &mut dyn FrameCapture,
    warmup: Duration,
    duration: Duration,
    period: Option<Duration>,
) -> Result<Vec<Value>> {
    let started = Instant::now();
    let sample_start = started + warmup;
    let deadline = sample_start + duration;
    let mut next = started;
    let mut calls = 0_u64;
    let mut errors = 0_u64;
    let mut fresh = 0_u64;
    let mut previous = None;
    let mut last_dimensions = None;
    let mut latencies = Vec::new();
    while Instant::now() < deadline {
        let call = Instant::now();
        let outcome = capture.capture_frame();
        let measured = call >= sample_start;
        if measured {
            calls += 1;
        }
        match outcome {
            Ok(frame) => {
                ensure!(
                    frame.macos_cv_pixel_buffer().is_some(),
                    "expected native capture buffer"
                );
                if measured {
                    latencies.push(millis(call.elapsed()));
                    fresh += u64::from(previous != Some(frame.timestamp_us));
                    last_dimensions = Some((frame.width, frame.height));
                }
                previous = Some(frame.timestamp_us);
                black_box(frame);
            }
            Err(_) if measured => errors += 1,
            Err(_) => {}
        }
        if let Some(period) = period {
            next += period;
            let now = Instant::now();
            if next > now {
                thread::sleep(next.duration_since(now));
            } else {
                next = now;
            }
        }
    }
    ensure!(
        fresh > 0,
        "capture produced no fresh frame ({errors}/{calls} errors)"
    );
    let (width, height) = last_dimensions.context("capture frame dimensions")?;
    let elapsed = sample_start.elapsed().as_secs_f64();
    let mut metrics = latency("capture_call", &mut latencies);
    metrics.extend([
        metric("sample_elapsed", elapsed, "s", "neutral"),
        metric("attempted_frames", calls, "frames", "neutral"),
        metric("fresh_frames", fresh, "frames", "higher"),
        metric("capture_errors", errors, "frames", "lower"),
        metric("fresh_fps", fresh as f64 / elapsed, "frames/s", "higher"),
        metric(
            "duplicate_timestamps",
            calls - errors - fresh,
            "frames",
            "lower",
        ),
        metric("output_width", width as u64, "px", "neutral"),
        metric("output_height", height as u64, "px", "neutral"),
    ]);
    Ok(metrics)
}

#[test]
#[ignore = "measures signed VideoToolbox and OpenH264 images"]
fn signed_codec_performance() -> Result<()> {
    let (warmup, sample) = require_performance_mode()?;
    let source = BackendSource::Installed;
    let hardware: HardwareCodecApi =
        source.capability(HardwareCodecApi::ID, HardwareCodecApi::ROLE)?;
    for (label, w, h, rate) in [
        ("1080p", 1920, 1080, 12_000_000),
        ("2160p", 3840, 2160, 35_000_000),
    ] {
        for (codec, mode, decoder) in [
            ("h264", Encoder::VideoToolboxH264, "videotoolbox"),
            ("hevc", Encoder::VideoToolboxHevc, "videotoolbox_hevc"),
        ] {
            let start = Instant::now();
            let enc = (hardware.encoder)(mode, w, h, 60, rate, ColorMode::Full)?;
            let dec = (hardware.decoder)(decoder)?;
            codec_window(
                &format!("codec.macos.videotoolbox.{codec}.{label}"),
                enc,
                dec,
                (w, h, rate),
                warmup,
                sample,
                millis(start.elapsed()),
            )?;
        }
    }
    let start = Instant::now();
    let (w, h, rate) = (1920, 1080, 12_000_000);
    let enc = Box::new(source.encoder(w, h, 60, rate)?);
    let dec = Box::new(source.decoder()?);
    codec_window(
        "codec.macos.openh264.h264.1080p",
        enc,
        dec,
        (w, h, rate),
        warmup,
        sample,
        millis(start.elapsed()),
    )?;
    Ok(())
}

fn codec_window(
    scenario: &str,
    mut encoder: Box<dyn mrd_pipeline_core::VideoEncoder + Send>,
    mut decoder: Box<dyn mrd_pipeline_core::VideoDecoder>,
    (width, height, bitrate): (usize, usize, u32),
    warmup: Duration,
    duration: Duration,
    open_ms: f64,
) -> Result<()> {
    let mut frames: Vec<_> = (0..8).map(|phase| pattern(width, height, phase)).collect();
    let sample_start = Instant::now() + warmup;
    let deadline = sample_start + duration;
    let mut sequence = 0_u64;
    let mut submitted = 0_u64;
    let mut units = 0_u64;
    let mut decoded = 0_u64;
    let mut bytes = 0_u64;
    let mut encode_times = Vec::new();
    let mut decode_times = Vec::new();
    while Instant::now() < deadline {
        let slot = sequence as usize % frames.len();
        frames[slot].timestamp_us = sequence * 1_000_000 / 60;
        sequence += 1;
        let started = Instant::now();
        let output = encoder.encode(&frames[slot])?;
        let measured = started >= sample_start;
        if measured {
            submitted += 1;
            encode_times.push(millis(started.elapsed()));
        }
        for unit in output {
            let start = Instant::now();
            decoder.push_access_unit(&unit.bytes)?;
            let received = decoder.drain_decoded_frames();
            if measured {
                decode_times.push(millis(start.elapsed()));
                units += 1;
                bytes += unit.bytes.len() as u64;
                decoded += received.len() as u64;
            }
            for frame in received {
                ensure!(
                    (frame.width, frame.height) == (width, height),
                    "unexpected decoded dimensions"
                );
                black_box(frame);
            }
        }
    }
    ensure!(decoded > 0, "{scenario} decoded no frames");
    let elapsed = sample_start.elapsed().as_secs_f64();
    let mut metrics = latency("encode_call", &mut encode_times);
    metrics.extend(latency("decode_call", &mut decode_times));
    metrics.extend([
        metric("codec_open", open_ms, "ms", "lower"),
        metric("sample_elapsed", elapsed, "s", "neutral"),
        metric("submitted_frames", submitted, "frames", "neutral"),
        metric("encoded_units", units, "units", "neutral"),
        metric("decoded_frames", decoded, "frames", "neutral"),
        metric(
            "roundtrip_fps",
            decoded as f64 / elapsed,
            "frames/s",
            "higher",
        ),
        metric(
            "compressed_throughput",
            bytes as f64 * 8.0 / elapsed / 1_000_000.0,
            "Mb/s",
            "neutral",
        ),
        metric(
            "mean_compressed_bytes",
            bytes as f64 / units as f64,
            "B/unit",
            "neutral",
        ),
    ]);
    emit(
        scenario,
        metrics,
        json!({
            "width":width,"height":height,"fps_parameter":60,"bitrate_parameter_bps":bitrate,
            "input":"8 moving checkerboard BGRA frames, precomputed", "pace":"unpaced serial encode/decode",
            "warmup_secs":warmup.as_secs(),
        }),
    );
    Ok(())
}

fn pattern(width: usize, height: usize, phase: usize) -> CapturedFrame {
    let mut pixels = vec![0; width * height * 4];
    for (y, row) in pixels.chunks_exact_mut(width * 4).enumerate() {
        for (x, pixel) in row.chunks_exact_mut(4).enumerate() {
            let col = x + phase * 17;
            let tile = (col / 64 + y / 64) % 2;
            pixel.copy_from_slice(&[
                (col % 256) as u8,
                (y % 256) as u8,
                (32 + 192 * tile) as u8,
                255,
            ]);
        }
    }
    CapturedFrame::from_cpu(width, height, FramePixelFormat::Bgra32, 0, pixels)
}

fn millis(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}
