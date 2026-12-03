use super::LAN_QUIC_TRANSPORT_MUX_V1;
use crate::AppState;
use mrd_ipc::{MediaPipelineSnapshot, MediaProfile, ProbeSnapshot};
use mrd_proto::SessionId;
use serde_json::{json, Value};
use std::{collections::BTreeMap, sync::Arc, time::Duration};
use tokio::{task::JoinHandle, time::Instant};

const FIRST_FRAME_POLL_MS: u64 = 2;

pub(super) struct Config {
    profile_id: String,
    codec: String,
    warmup: Duration,
    sample: Duration,
}

impl Config {
    pub(super) fn from_env(native_capture: bool) -> Option<Self> {
        if !native_capture || std::env::var("MRD_PERF").as_deref() != Ok("1") {
            return None;
        }
        let profile_id = std::env::var("MRD_PERF_PROFILE").unwrap_or_else(|_| "360p30".into());
        let codec = std::env::var("MRD_PERF_CODEC").unwrap_or_else(|_| "h264".into());
        assert!(
            matches!(profile_id.as_str(), "360p30" | "720p30" | "1080p60"),
            "MRD_PERF_PROFILE must be 360p30, 720p30 or 1080p60"
        );
        assert!(
            matches!(codec.as_str(), "auto" | "h264" | "hevc"),
            "MRD_PERF_CODEC must be auto, h264 or hevc"
        );
        Some(Self {
            profile_id,
            codec,
            warmup: duration_from_env("MRD_PERF_WARMUP_SECS", 3, 1..=30),
            sample: duration_from_env("MRD_PERF_SAMPLE_SECS", 12, 2..=120),
        })
    }

    pub(super) fn profile(&self) -> Option<MediaProfile> {
        if self.codec == "auto" {
            return None;
        }
        let (width, height, fps, bitrate_mbps) = match self.profile_id.as_str() {
            "360p30" => (640, 360, 30, 5),
            "720p30" => (1280, 720, 30, 10),
            "1080p60" => (1920, 1080, 60, 20),
            _ => unreachable!("validated benchmark profile"),
        };
        Some(MediaProfile {
            width,
            height,
            fps,
            bitrate_mbps,
            codec: self.codec.clone(),
            ..MediaProfile::default()
        })
    }

    pub(super) async fn measure(
        &self,
        controller: &AppState,
        target: &AppState,
        id: &SessionId,
        startup: StartupMetrics,
        native_screen: bool,
    ) -> Value {
        let warmup_started = Instant::now();
        tokio::time::sleep(self.warmup).await;
        let before = sample(controller, target, id).await;
        let warmup_ms = milliseconds(warmup_started.elapsed());

        tokio::time::sleep_until(before.observed_at + self.sample).await;
        let after = sample(controller, target, id).await;
        let elapsed = after.observed_at.duration_since(before.observed_at);
        let sample_secs = elapsed.as_secs_f64();
        let received = after.probe.frames_received - before.probe.frames_received;
        let decoded = after.probe.frames_decoded - before.probe.frames_decoded;
        assert!(
            decoded > 0 && received >= decoded,
            "signed session stalled during sampling"
        );

        let mut metrics = vec![
            metric(
                "request_to_first_decoded_observed",
                startup.request_to_first_ms,
                "ms",
                Some("lower"),
            ),
            metric(
                "approval_to_first_decoded_observed",
                startup.approval_to_first_ms,
                "ms",
                Some("lower"),
            ),
            metric("warmup_elapsed", warmup_ms, "ms", None),
            metric("sample_elapsed", milliseconds(elapsed), "ms", None),
            metric("received_frames", received as f64, "frames", None),
            metric("decoded_frames", decoded as f64, "frames", None),
            metric(
                "received_fps",
                received as f64 / sample_secs,
                "fps",
                Some("higher"),
            ),
            metric(
                "decoded_fps",
                decoded as f64 / sample_secs,
                "fps",
                Some("higher"),
            ),
            metric(
                "dropped_frames",
                (after.probe.frames_dropped - before.probe.frames_dropped) as f64,
                "frames",
                Some("lower"),
            ),
            metric(
                "sequence_gap_drops",
                (after.probe.sequence_gap_drops - before.probe.sequence_gap_drops) as f64,
                "frames",
                Some("lower"),
            ),
            metric(
                "decode_error_drops",
                (after.probe.decode_error_drops - before.probe.decode_error_drops) as f64,
                "frames",
                Some("lower"),
            ),
            metric(
                "transient_drops",
                (after.probe.transient_drops - before.probe.transient_drops) as f64,
                "frames",
                Some("lower"),
            ),
        ];

        let previous_sender = &before.sender.sender_transport;
        let sender = &after.sender.sender_transport;
        for (name, previous, current) in [
            (
                "sender_completed_frames",
                previous_sender.frames_completed,
                sender.frames_completed,
            ),
            (
                "sender_repeated_latest_frames",
                previous_sender.repeated_latest_frames,
                sender.repeated_latest_frames,
            ),
            (
                "sender_capture_cv_pixel_buffer_frames",
                previous_sender.capture_macos_cv_pixel_buffer_frames,
                sender.capture_macos_cv_pixel_buffer_frames,
            ),
            (
                "sender_capture_cpu_frames",
                previous_sender.capture_cpu_frames,
                sender.capture_cpu_frames,
            ),
            (
                "sender_capture_non_repeated_frames",
                previous_sender.capture_non_repeated_frames,
                sender.capture_non_repeated_frames,
            ),
            (
                "sender_capture_freshness_unknown_frames",
                previous_sender.capture_freshness_unknown_frames,
                sender.capture_freshness_unknown_frames,
            ),
        ] {
            metrics.push(metric(name, (current - previous) as f64, "frames", None));
        }

        let encoded_bytes =
            sender.encoded_access_unit_bytes - previous_sender.encoded_access_unit_bytes;
        metrics.push(metric(
            "sender_encoded_bytes",
            encoded_bytes as f64,
            "bytes",
            None,
        ));
        metrics.push(metric(
            "sender_encoded_bitrate",
            encoded_bytes as f64 * 8.0 / (sample_secs * 1_000_000.0),
            "Mbps",
            None,
        ));
        let mut stage_counts = BTreeMap::new();
        for stage in after
            .sender
            .stage_metrics
            .iter()
            .chain(&after.receiver.stage_metrics)
        {
            if !matches!(
                stage.stage.as_str(),
                "sender.capture"
                    | "sender.prepare"
                    | "sender.encode"
                    | "sender.send_reliable"
                    | "sender.send_datagram"
                    | "sender.stats_send"
                    | "receiver.read"
                    | "receiver.reassemble"
                    | "receiver.decode"
                    | "receiver.record"
            ) {
                continue;
            }
            if stage_counts.contains_key(stage.stage.as_str()) {
                continue;
            }
            stage_counts.insert(stage.stage.as_str(), stage.sample_count);
            for (percentile, value) in [
                ("p50", stage.p50_ms),
                ("p95", stage.p95_ms),
                ("p99", stage.p99_ms),
            ] {
                if let Some(value) = value {
                    metrics.push(metric(
                        &format!("{}.{}", stage.stage, percentile),
                        value,
                        "ms",
                        Some("lower"),
                    ));
                }
            }
        }
        if let (Some(start), Some(end)) = (before.usage, after.usage) {
            metrics.push(metric(
                "fixture_process_cpu",
                100.0 * (end.cpu_seconds - start.cpu_seconds) / sample_secs,
                "%",
                Some("lower"),
            ));
            metrics.push(metric(
                "fixture_process_peak_rss",
                end.peak_rss_bytes as f64 / (1024.0 * 1024.0),
                "MiB",
                Some("lower"),
            ));
        }

        let requested = self.profile().map_or_else(
            || json!({ "codec": "auto" }),
            |profile| {
                json!({
                    "width": profile.width,
                    "height": profile.height,
                    "fps": profile.fps,
                    "bitrate_mbps": profile.bitrate_mbps,
                    "codec": profile.codec,
                })
            },
        );
        let transport_mux = target
            .peer_media_capabilities
            .lock()
            .await
            .supports(id, LAN_QUIC_TRANSPORT_MUX_V1);
        json!({
            "scenario": if native_screen { "session.lan.native" } else { "session.lan.synthetic" },
            "metrics": metrics,
            "context": {
                "profile_id": if self.codec == "auto" { "auto" } else { &self.profile_id },
                "requested": requested,
                "actual": {
                    "width": after.probe.media_probe_width,
                    "height": after.probe.media_probe_height,
                    "fps": after.probe.media_probe_target_fps,
                    "bitrate_mbps": after.probe.media_probe_target_bitrate_mbps,
                    "codec": after.receiver.active_codec,
                    "encoder": after.sender.active_encoder,
                    "decoder": after.receiver.active_decoder,
                    "capture_memory_path": sender.capture_memory_path,
                    "capture_source_kind": sender.capture_source_kind,
                    "route": "lan_quic",
                    "transport_mux": transport_mux,
                },
                "first_frame_poll_interval_ms": FIRST_FRAME_POLL_MS,
                "startup_clock": "local signed request or immediate fixture approval to first observed decoded frame, after identity setup and backend preflight",
                "capture_workload": if native_screen {
                    "local desktop, with no injected motion"
                } else {
                    "generated NV12 CVPixelBuffer pattern"
                },
                "stage_sample_counts": stage_counts,
                "stage_window": "Latest bounded rolling stage snapshots. Method wall time can include queue waits or begin asynchronous hardware work.",
                "send_stage": if transport_mux {
                    "the negotiated mux does asynchronous endpoint I/O and the media pipeline has no per-frame send stage on this route"
                } else {
                    "reported send timings measure the media pipeline method duration"
                },
                "sender_counters": "Differences between sender snapshots published about once per second. Completed frames can contain the same screen content.",
                "receiver_counters": "Differences between probe snapshots. Received includes decoded frames and registered transient or decode-error frames.",
                "process_resources": "The test process includes both peers, runtime threads and loaded backends. CPU is percent of one logical CPU. RSS is the lifetime high-water mark.",
                "scope": "Loopback between two signed session endpoints on one Mac. Measurement ends at decoding.",
            },
        })
    }
}

fn duration_from_env(name: &str, default: u64, limit: std::ops::RangeInclusive<u64>) -> Duration {
    let value = std::env::var(name)
        .ok()
        .map(|value| {
            value
                .parse()
                .unwrap_or_else(|_| panic!("{name} must be an integer number of seconds"))
        })
        .unwrap_or(default);
    assert!(limit.contains(&value), "{name} must be in {limit:?}");
    Duration::from_secs(value)
}

pub(super) struct Startup {
    requested_at: Instant,
    first_decoded: JoinHandle<Instant>,
}

pub(super) struct StartupMetrics {
    request_to_first_ms: f64,
    approval_to_first_ms: f64,
}

pub(super) fn watch_startup(controller: Arc<AppState>, id: SessionId) -> Startup {
    let requested_at = Instant::now();
    let first_decoded = tokio::spawn(async move {
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                if controller.probes.lock().await.snapshot(&id).frames_decoded != 0 {
                    return Instant::now();
                }
                tokio::time::sleep(Duration::from_millis(FIRST_FRAME_POLL_MS)).await;
            }
        })
        .await
        .expect("signed LAN startup should decode a frame")
    });
    Startup {
        requested_at,
        first_decoded,
    }
}

impl Startup {
    pub(super) async fn finish(self, approved_at: Instant) -> StartupMetrics {
        let first = self.first_decoded.await.expect("startup observer");
        assert!(
            first >= approved_at,
            "decoded a frame before fixture consent"
        );
        StartupMetrics {
            request_to_first_ms: milliseconds(first.duration_since(self.requested_at)),
            approval_to_first_ms: milliseconds(first.duration_since(approved_at)),
        }
    }
}

struct Sample {
    observed_at: Instant,
    probe: ProbeSnapshot,
    sender: MediaPipelineSnapshot,
    receiver: MediaPipelineSnapshot,
    usage: Option<ProcessUsage>,
}

async fn sample(controller: &AppState, target: &AppState, id: &SessionId) -> Sample {
    let probe = controller.probes.lock().await.snapshot(id);
    let observed_at = Instant::now();
    let usage = process_usage();
    let sender = target.media_pipelines.lock().await.snapshot(id);
    let receiver = controller.media_pipelines.lock().await.snapshot(id);
    Sample {
        observed_at,
        probe,
        sender,
        receiver,
        usage,
    }
}

struct ProcessUsage {
    cpu_seconds: f64,
    peak_rss_bytes: i64,
}

fn process_usage() -> Option<ProcessUsage> {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    if unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) } != 0 {
        return None;
    }
    let usage = unsafe { usage.assume_init() };
    let seconds = |time: libc::timeval| time.tv_sec as f64 + time.tv_usec as f64 / 1_000_000.0;
    Some(ProcessUsage {
        cpu_seconds: seconds(usage.ru_utime) + seconds(usage.ru_stime),
        peak_rss_bytes: usage.ru_maxrss,
    })
}

fn metric(name: &str, value: f64, unit: &str, direction: Option<&str>) -> Value {
    match direction {
        Some(direction) => {
            json!({"name": name, "value": value, "unit": unit, "direction": direction})
        }
        None => json!({"name": name, "value": value, "unit": unit}),
    }
}

fn milliseconds(elapsed: Duration) -> f64 {
    elapsed.as_secs_f64() * 1000.0
}
