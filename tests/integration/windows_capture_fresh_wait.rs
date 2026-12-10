#![cfg(windows)]

use std::{
    env, fs,
    time::{Duration, Instant},
};

use anyhow::{ensure, Context, Result};
use mrd_capture_winrt::WinrtCapture;
use mrd_pipeline_core::{FrameCapture, FrameMemoryKind};
use serde_json::{json, Value};

const DEFAULT_SAMPLES: usize = 60;
const DEFAULT_TIMEOUT_MS: u64 = 250;

#[test]
#[ignore = "requires an interactive Windows desktop and a visible window HWND"]
fn windows_capture_window_wait_reports_latency_distribution() -> Result<()> {
    let hwnd_text = env::var("MRD_CAPTURE_WINDOW_HWND")
        .context("set MRD_CAPTURE_WINDOW_HWND to a visible window handle")?;
    let hwnd = parse_hwnd(&hwnd_text)?;
    let samples = env::var("MRD_WINDOWS_CAPTURE_WAIT_FRAMES")
        .map_or(Ok(DEFAULT_SAMPLES), |value| value.parse::<usize>())?;
    let timeout = Duration::from_millis(
        env::var("MRD_WINDOWS_CAPTURE_WAIT_TIMEOUT_MS")
            .map_or(Ok(DEFAULT_TIMEOUT_MS), |value| value.parse::<u64>())?,
    );
    ensure!(samples > 0, "capture wait requires at least one sample");

    let shared = env::var("MRD_WINDOWS_CAPTURE_WAIT_MEMORY")
        .map(|value| value.eq_ignore_ascii_case("shared_capture"))
        .unwrap_or(false);
    let mut capture = if shared {
        WinrtCapture::from_window_handle_shared_texture(hwnd)
            .context("create shared WinRT window capture")?
    } else {
        WinrtCapture::from_window_handle(hwnd).context("create WinRT window capture")?
    };
    capture.start().context("start WinRT window capture")?;

    let started = Instant::now();
    let mut latencies_ms = Vec::with_capacity(samples);
    let mut successes = 0_u64;
    let mut failures = 0_u64;
    let mut zero_copy_frames = 0_u64;
    let mut width = None;
    let mut height = None;
    let mut frame_bytes = None;

    for _ in 0..samples {
        let request_started = Instant::now();
        match capture.capture_frame_with_timeout(timeout) {
            Ok(frame) => {
                latencies_ms.push(request_started.elapsed().as_secs_f64() * 1000.0);
                width = Some(frame.width as u32);
                height = Some(frame.height as u32);
                frame_bytes = Some(frame.data.len());
                if capture.output_memory_kind() == FrameMemoryKind::D3D11SharedBgra
                    && frame.d3d11_shared_bgra().is_some()
                {
                    zero_copy_frames += 1;
                }
                successes += 1;
            }
            Err(error) => {
                eprintln!("window capture sample failed: {error}");
                failures += 1;
            }
        }
    }

    let duration_sec = started.elapsed().as_secs_f64();
    let result = json!({
        "source_id": format!("windows:window:0x{hwnd:x}"),
        "backend": if shared { "winrt_window_shared" } else { "winrt_window" },
        "memory_path": if shared { "shared_capture" } else { "cpu" },
        "sample_count": samples,
        "success_count": successes,
        "failure_count": failures,
        "duration_sec": duration_sec,
        "capture_call_throughput_fps": successes as f64 / duration_sec.max(f64::EPSILON),
        "throughput_fps": successes as f64 / duration_sec.max(f64::EPSILON),
        "capture_policy": {
            "request": "capture_frame_with_timeout",
            "content_refresh_rate": "unknown; the API may reuse the last frame",
        },
        "latency_ms": distribution(&latencies_ms),
        "success_ratio": successes as f64 / samples as f64,
        "width": width,
        "height": height,
        "frame_bytes": frame_bytes,
        "zero_copy_hit_ratio": if successes > 0 {
            Some(zero_copy_frames as f64 / successes as f64)
        } else {
            None
        },
    });

    if let Ok(path) = env::var("MRD_WINDOWS_CAPTURE_WAIT_REPORT") {
        fs::write(&path, serde_json::to_vec_pretty(&result)?)?;
        println!("Capture wait report written to {path}");
    }
    println!("{}", serde_json::to_string_pretty(&result)?);

    if env::var_os("MRD_WINDOWS_CAPTURE_WAIT_REPORT_ONLY").is_none() {
        ensure!(
            successes > 0,
            "window capture returned no successful frames"
        );
    }
    capture.stop().context("stop WinRT window capture")?;
    Ok(())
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

fn distribution(values: &[f64]) -> Value {
    if values.is_empty() {
        return json!({"count": 0});
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let percentile = |percent: f64| sorted[((sorted.len() - 1) as f64 * percent).round() as usize];
    json!({
        "count": values.len(),
        "p50_ms": percentile(0.50),
        "p95_ms": percentile(0.95),
        "p99_ms": percentile(0.99),
        "max_ms": sorted[sorted.len() - 1],
    })
}

#[cfg(test)]
mod tests {
    use super::parse_hwnd;

    #[test]
    fn parses_decimal_hex_and_canonical_window_source_ids() {
        assert_eq!(parse_hwnd("461286").unwrap(), 461286);
        assert_eq!(parse_hwnd("0x709e6").unwrap(), 0x709e6);
        assert_eq!(parse_hwnd("windows:window:0x1234").unwrap(), 0x1234);
    }

    #[test]
    fn rejects_empty_zero_and_malformed_window_handles() {
        assert!(parse_hwnd("").is_err());
        assert!(parse_hwnd("0").is_err());
        assert!(parse_hwnd("windows:window:not-a-hwnd").is_err());
    }
}
