//! One process per synthetic scene/policy trial. All sockets are literal loopback.
#[path = "../../../../tests/benchmarks/fixtures/desktop_layered_scene.rs"]
mod desktop_layered_scene;
#[path = "../../../../tests/benchmarks/fixtures/desktop_motion_scenes.rs"]
mod desktop_motion_scenes;
#[path = "../../../../tests/benchmarks/fixtures/desktop_scenes.rs"]
mod desktop_scenes;
mod link;
mod preview;
mod quality;
mod trace;

use bytes::Bytes;
use desktop_scenes::{DesktopCorpus, FPS, FRAMES, H, W};
use mrd_codec_desktop::hybrid::{HybridDecoder, HybridEncoder, Picture};
use mrd_codec_desktop::stabilized::Mode;
#[cfg(all(target_os = "macos", feature = "videotoolbox"))]
use mrd_codec_desktop::stabilized::{StabilizedDecoder, StabilizedEncoder};
use mrd_codec_desktop::{DesktopDecoder, DesktopEncoder, Nv12Size};
use mrd_encode_openh264::OpenH264Encoder;
use mrd_pipeline_core::{CapturedFrame, FramePixelFormat, VideoEncoder};
use mrd_transport_quic_quinn::QuinnDatagramPair;
use openh264::decoder::Decoder;
use quality::Quality;
use serde_json::{json, Value};
use std::{
    error::Error,
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

enum Codec {
    Desktop(Box<DesktopEncoder>, DesktopDecoder),
    H264(Box<OpenH264Encoder>, Box<Decoder>),
    Hybrid(Box<HybridEncoder>, Box<HybridDecoder>),
    #[cfg(all(target_os = "macos", feature = "videotoolbox"))]
    Stabilized(Box<StabilizedEncoder>, Box<StabilizedDecoder>),
}

struct Packet {
    message: Bytes,
    codec_bytes: usize,
    key: bool,
    mode: Mode,
}

impl Codec {
    fn new(policy: &str, size: Nv12Size) -> Result<Self> {
        match policy {
            "adaptive" => Ok(Self::Hybrid(
                Box::new(HybridEncoder::new(size, FPS as u32, 8_000_000)?),
                Box::new(HybridDecoder::new(size)?),
            )),
            #[cfg(all(target_os = "macos", feature = "videotoolbox"))]
            "adaptive-vt"
            | "adaptive-vt-500k"
            | "adaptive-vt-500k-half"
            | "adaptive-vt-pan"
            | "adaptive-vt-pan-500k"
            | "adaptive-vt-regions"
            | "adaptive-vt-regions-500k" => {
                use mrd_codec_desktop::hybrid::VideoResolution;
                let rate = if !policy.contains("500k") {
                    8_000_000
                } else {
                    500_000
                };
                let resolution = if policy.ends_with("-half") {
                    VideoResolution::Half
                } else {
                    VideoResolution::Full
                };
                let encoder = HybridEncoder::new_videotoolbox(size, FPS as u32, rate, resolution)?;
                let decoder = HybridDecoder::new_videotoolbox(size, resolution)?;
                if policy.contains("-pan") || policy.contains("-regions") {
                    let mut encoder = StabilizedEncoder::new(size, encoder, rate, FPS as u32)?;
                    let mut decoder = StabilizedDecoder::new(size, decoder)?;
                    if policy.contains("-regions") {
                        encoder.enable_regional_motion()?;
                        decoder.enable_regional_motion()?;
                    }
                    if policy.ends_with("-500k") {
                        encoder.set_spatial_key_budget(rate as usize / 32);
                    }
                    Ok(Self::Stabilized(Box::new(encoder), Box::new(decoder)))
                } else {
                    Ok(Self::Hybrid(Box::new(encoder), Box::new(decoder)))
                }
            }
            "desktop" | "desktop-spans" => {
                let mut encoder = DesktopEncoder::new(size)?;
                encoder.set_scroll_prediction(policy == "desktop");
                Ok(Self::Desktop(Box::new(encoder), DesktopDecoder::new(size)?))
            }
            "h264-8m" | "h264-500k" => {
                let bitrate = if policy == "h264-500k" {
                    500_000
                } else {
                    8_000_000
                };
                Ok(Self::H264(
                    Box::new(OpenH264Encoder::new_for_desktop(W, H, FPS as u32, bitrate)?),
                    Box::new(Decoder::new()?),
                ))
            }
            _ => Err("unknown codec policy".into()),
        }
    }

    fn encode(&mut self, frame: &CapturedFrame) -> Result<Option<Packet>> {
        match self {
            #[cfg(all(target_os = "macos", feature = "videotoolbox"))]
            Self::Stabilized(enc, _) => Ok(enc.encode(frame, false)?.map(|u| Packet {
                key: u.is_keyframe,
                mode: u.mode,
                codec_bytes: u.codec_bytes,
                message: u.bytes.into(),
            })),
            Self::Desktop(enc, _) => {
                let packet = enc.encode(&frame.data, frame.timestamp_us, false)?;
                Ok(Some(Packet {
                    mode: Mode::Desktop,
                    key: packet.is_keyframe,
                    codec_bytes: packet.bytes.len(),
                    message: packet.bytes.into(),
                }))
            }
            Self::H264(enc, _) => {
                let mut aus = enc.encode(frame)?;
                assert!(
                    aus.len() <= 1,
                    "expected one access unit per accepted input"
                );
                let Some(au) = aus.pop() else { return Ok(None) };
                assert_eq!(au.timestamp_us, frame.timestamp_us);
                let mut message = Vec::with_capacity(8 + au.bytes.len());
                message.extend_from_slice(&au.timestamp_us.to_le_bytes());
                message.extend_from_slice(&au.bytes);
                Ok(Some(Packet {
                    mode: Mode::H264,
                    key: au.is_keyframe,
                    codec_bytes: au.bytes.len(),
                    message: message.into(),
                }))
            }
            Self::Hybrid(enc, _) => Ok(enc.encode(frame, false)?.map(|u| Packet {
                key: u.is_keyframe,
                mode: u.mode.into(),
                codec_bytes: u.codec_len(),
                message: u.bytes.into(),
            })),
        }
    }

    // Capture the decode endpoint before scoring pixels.
    fn receive(
        &mut self,
        wire: &[u8],
        frame: &CapturedFrame,
        index: usize,
        typing: bool,
        quality: &mut Quality,
    ) -> Result<Option<Instant>> {
        match self {
            #[cfg(all(target_os = "macos", feature = "videotoolbox"))]
            Self::Stabilized(_, dec) => {
                let Some(pic) = dec.decode(wire)? else {
                    return Ok(None);
                };
                let end = Instant::now();
                assert_eq!(pic.timestamp_us, frame.timestamp_us);
                match pic.mode {
                    Mode::MotionPatch | Mode::SpatialKey => {
                        assert!(pic.native_timestamp.is_none());
                        quality.score_nv12(index, typing, &frame.data, pic.nv12, W);
                    }
                    Mode::Desktop => quality.lossless(index, typing, &frame.data, pic.nv12),
                    Mode::H264 => {
                        assert_eq!(pic.native_timestamp, Some(frame.timestamp_us));
                        quality.native_callbacks += 1;
                        quality.score_nv12(index, typing, &frame.data, pic.nv12, W);
                    }
                }
                Ok(Some(end))
            }
            Self::Hybrid(_, dec) => {
                let Some(pic) = dec.decode(wire)? else {
                    return Ok(None);
                };
                let end = Instant::now();
                assert_eq!(pic.timestamp_us, frame.timestamp_us);
                match pic.picture {
                    Picture::Desktop(d) => quality.lossless(index, typing, &frame.data, d.nv12),
                    Picture::H264(v) => quality.h264(index, typing, &frame.data, &v),
                    #[cfg(all(target_os = "macos", feature = "videotoolbox"))]
                    Picture::VideoToolbox(v) => {
                        assert_eq!(v.timestamp_us, frame.timestamp_us, "native callback PTS");
                        quality.native_nv12(index, typing, &frame.data, &v);
                    }
                }
                Ok(Some(end))
            }
            Self::Desktop(_, dec) => {
                let pic = dec.decode(wire)?;
                let end = Instant::now();
                assert_eq!(
                    (pic.sequence, pic.timestamp_us),
                    (index as u64, frame.timestamp_us)
                );
                quality.lossless(index, typing, &frame.data, pic.nv12);
                Ok(Some(end))
            }
            Self::H264(_, dec) => {
                let (pts, au) = wire.split_at(8);
                assert_eq!(u64::from_le_bytes(pts.try_into()?), frame.timestamp_us);
                let Some(pic) = dec.decode(au)? else {
                    return Ok(None);
                };
                let end = Instant::now();
                quality.h264(index, typing, &frame.data, &pic);
                Ok(Some(end))
            }
        }
    }
}

async fn transfer(pair: &QuinnDatagramPair, bytes: Bytes, limit: usize) -> Result<Bytes> {
    let (_, received) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::try_join!(
            pair.client.send_reliable_message_persistent(bytes),
            pair.server.read_reliable_message_persistent(limit)
        )
    })
    .await??;
    Ok(received)
}

#[derive(Default)]
struct Times(Vec<f64>);
impl Times {
    fn push(&mut self, time: Duration) {
        self.0.push(time.as_secs_f64() * 1000.0);
    }
    fn metrics(&mut self, name: &str, metrics: &mut Vec<Value>) {
        self.0.sort_unstable_by(f64::total_cmp);
        for p in [50, 95, 99] {
            let rank = (p * self.0.len()).div_ceil(100) - 1;
            metrics.push(metric(&format!("{name}_p{p}"), self.0[rank], "ms", "lower"));
        }
    }
}

fn metric(name: &str, value: f64, unit: &str, direction: &str) -> Value {
    json!({"name":name,"value":value,"unit":unit,"direction":direction})
}

#[cfg(unix)]
fn usage() -> Result<(f64, f64)> {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    // The kernel initializes rusage on success.
    if unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let u = unsafe { usage.assume_init() };
    let seconds = |v: libc::timeval| v.tv_sec as f64 + v.tv_usec as f64 / 1e6;
    let rss_unit = if cfg!(target_os = "macos") {
        1.0
    } else {
        1024.0
    };
    Ok((
        seconds(u.ru_utime) + seconds(u.ru_stime),
        u.ru_maxrss as f64 * rss_unit / 1_048_576.0,
    ))
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let mut args: Vec<_> = std::env::args().skip(1).collect();
    let trace_enabled = args.last().is_some_and(|arg| arg == "--frame-trace");
    if trace_enabled {
        args.pop();
    }
    let crop = if let Some(position) = args.iter().position(|a| a == "--crop") {
        if args.len() != position + 3 {
            return Err("--crop requires FRAME and a new directory".into());
        }
        let suffix = args.split_off(position);
        Some((
            suffix[1].parse::<usize>()?,
            std::path::PathBuf::from(&suffix[2]),
        ))
    } else {
        None
    };
    if !(2..=4).contains(&args.len()) || args.get(3).is_some_and(|s| s != "reference-keys") {
        return Err("usage: desktop_probe SCENE POLICY [FORWARD_UDP_KBPS [reference-keys]] [--crop FRAME DIR] [--frame-trace]".into());
    }
    let (scene, policy) = (&args[0], &args[1]);
    let layered = scene == desktop_layered_scene::NAME;
    let motion_scene = desktop_motion_scenes::NAMES.contains(&scene.as_str());
    let held_out = motion_scene || layered;
    if !held_out && !["static", "typing", "scroll", "motion", "mixed"].contains(&scene.as_str()) {
        return Err("unknown scene".into());
    }
    let size = Nv12Size::new(W, H)?;
    let open_start = Instant::now();
    let mut codec = Codec::new(policy, size)?;
    let capacity = args.get(2).map(|s| s.parse::<u32>()).transpose()?;
    if let Some(kbps) = capacity {
        let compact = args.len() == 3;
        match &mut codec {
            Codec::Hybrid(enc, _) if compact => enc.set_link_capacity(kbps, FPS as u32)?,
            Codec::Desktop(enc, _) if compact => enc.set_link_capacity(kbps, FPS as u32)?,
            #[cfg(all(target_os = "macos", feature = "videotoolbox"))]
            Codec::Stabilized(enc, _) => enc.set_link_capacity(kbps, FPS as u32, compact)?,
            _ => {}
        }
    }
    let codec_open = open_start.elapsed();
    let (pair, link) = if let Some(kbps) = capacity {
        let (pair, link) = link::ForwardLink::connect(kbps).await?;
        (pair, Some(link))
    } else {
        (QuinnDatagramPair::loopback().await?, None)
    };
    transfer(&pair, Bytes::from_static(b"warmup"), 32).await?;
    tokio::time::sleep(Duration::from_millis(60)).await;
    let start_tx = pair.client.udp_bytes_sent();
    let start_rx = pair.server.udp_bytes_sent();
    let link_start = link.as_ref().map(|l| l.counters()).transpose()?;
    let corpus = DesktopCorpus::new();
    let motion_corpus = motion_scene.then(desktop_motion_scenes::MotionCorpus::new);
    let layered_corpus = layered.then(desktop_layered_scene::LayeredPanes::new);
    let mut frame =
        CapturedFrame::from_cpu(W, H, FramePixelFormat::Nv12, 0, vec![0; size.frame_len()]);
    let mut quality = Quality::default();
    quality.check_badge = held_out;
    if let Some((target, dir)) = crop {
        quality.preview = Some(preview::Preview::new(target, dir, held_out)?);
    }
    if layered {
        quality.enable_trail_quality();
    }
    if policy.starts_with("adaptive-vt") {
        quality.display = Some(quality::DisplayQuality::default());
    }
    let (mut encode, mut transport, mut decode, mut total) = (
        Times::default(),
        Times::default(),
        Times::default(),
        Times::default(),
    );
    let (mut keys, mut coded, mut received, mut decoded, mut on_time) = (0, 0, 0, 0, 0);
    let (mut codec_bytes, mut first_bytes, mut peak_bytes) = (0usize, 0, 0);
    let (mut first, mut last_pts, mut max_gap) = (None, 0u64, 0u64);
    let mut windows = vec![0u64; FRAMES / FPS];
    let mut window_tx = start_tx;
    let mut modes = Vec::new();
    let mut previous_mode = None;
    let mut desktop_frames = 0;
    let mut patch_frames = 0;
    let mut spatial_frames = 0;
    #[cfg(all(target_os = "macos", feature = "videotoolbox"))]
    let (mut peak_patch, mut peak_spatial_key) = (0, 0);
    let mut skipped_inputs = 0;
    let mut frame_trace = trace_enabled.then(|| Vec::with_capacity(FRAMES));
    #[cfg(unix)]
    let before = usage()?;
    let start = Instant::now();
    for index in 0..FRAMES {
        frame.timestamp_us = (index * 1_000_000 / FPS) as u64;
        let due = start + Duration::from_micros(frame.timestamp_us);
        tokio::time::sleep_until(due.into()).await;
        let capture = trace_enabled.then(Instant::now);
        if index > 0 && index.is_multiple_of(FPS) {
            let snapshot = pair.client.udp_bytes_sent();
            windows[index / FPS - 1] = snapshot - window_tx;
            window_tx = snapshot;
        }
        if let Some(c) = &layered_corpus {
            c.draw(index, &mut frame.data);
        } else if let Some(c) = &motion_corpus {
            c.draw(scene, index, &mut frame.data);
        } else {
            corpus.draw(scene, index, &mut frame.data);
        }
        if let Some(c) = &mut quality.preview {
            c.source(index, &frame.data);
        }
        let enc_start = Instant::now();
        let packet = codec.encode(&frame)?;
        let enc_end = Instant::now();
        encode.push(enc_end - enc_start);
        let traced = capture.map(|capture| trace::Frame {
            pts_us: frame.timestamp_us,
            due,
            capture,
            encode_start: enc_start,
            encoded: enc_end,
            delivery: None,
        });
        let Some(packet) = packet else {
            skipped_inputs += 1;
            quality.hold(index, &frame.data);
            if let (Some(rows), Some(row)) = (&mut frame_trace, traced) {
                rows.push(row);
            }
            continue;
        };
        coded += 1;
        desktop_frames += usize::from(packet.mode == Mode::Desktop);
        patch_frames += usize::from(packet.mode == Mode::MotionPatch);
        spatial_frames += usize::from(packet.mode == Mode::SpatialKey);
        #[cfg(all(target_os = "macos", feature = "videotoolbox"))]
        match packet.mode {
            Mode::MotionPatch => peak_patch = peak_patch.max(packet.message.len()),
            Mode::SpatialKey => peak_spatial_key = peak_spatial_key.max(packet.message.len()),
            _ => {}
        }
        if previous_mode != Some(packet.mode) {
            if packet.mode == Mode::MotionPatch {
                assert!(matches!(previous_mode, Some(Mode::H264 | Mode::SpatialKey)));
            } else {
                assert!(
                    packet.key,
                    "a base codec transition must start with a keyframe"
                );
            }
            modes.push(json!({"source_frame":index,"mode":format!("{:?}",packet.mode)}));
            previous_mode = Some(packet.mode);
        }
        keys += usize::from(packet.key);
        codec_bytes += packet.codec_bytes;
        peak_bytes = peak_bytes.max(packet.codec_bytes);
        if coded == 1 {
            first_bytes = packet.codec_bytes;
        }
        let expected = packet.message;
        let trace_link = link.as_ref().filter(|_| trace_enabled);
        let before_wire = trace_link.map(link::ForwardLink::counters).transpose()?;
        let wire = transfer(&pair, expected.clone(), size.max_packet_len())
            .await
            .map_err(|e| {
                format!(
                    "frame {index}, mode {:?}, {} bytes on {capacity:?} Kbps link: {e}",
                    packet.mode,
                    expected.len()
                )
            })?;
        let delivered = Instant::now();
        let after_wire = trace_link.map(link::ForwardLink::counters).transpose()?;
        transport.push(delivered - enc_end);
        assert!(wire == expected, "QUIC delivery mismatch");
        received += 1;
        let dec_start = Instant::now();
        let decoded_at = codec.receive(&wire, &frame, index, scene == "typing", &mut quality)?;
        if let Some(end) = decoded_at {
            decoded += 1;
            decode.push(end - dec_start);
            total.push(end - due);
            first.get_or_insert(end - start);
            max_gap = max_gap.max(frame.timestamp_us - last_pts);
            last_pts = frame.timestamp_us;
            on_time += usize::from(
                end <= start + Duration::from_micros(((index + 1) * 1_000_000 / FPS) as u64),
            );
        }
        if let (Some(rows), Some(mut row)) = (&mut frame_trace, traced) {
            row.delivery = Some(trace::Delivery {
                mode: packet.mode,
                key: packet.key,
                codec_bytes: packet.codec_bytes,
                message_bytes: expected.len(),
                arrived: delivered,
                decode_start: dec_start,
                decoded: decoded_at,
                link_counts: before_wire.zip(after_wire),
            });
            rows.push(row);
        }
    }
    if let Codec::H264(_, decoder) = &mut codec {
        assert!(
            decoder.flush_remaining()?.is_empty(),
            "unexpected delayed H.264 pictures"
        );
    }
    if let Codec::Hybrid(_, decoder) = &mut codec {
        assert!(
            decoder.flush_video()?.is_empty(),
            "unexpected buffered hybrid video"
        );
    }
    let seconds = FRAMES as f64 / FPS as f64;
    #[cfg(all(target_os = "macos", feature = "videotoolbox"))]
    if let Codec::Stabilized(_, decoder) = &mut codec {
        assert!(decoder.flush_is_empty()?);
    }
    tokio::time::sleep_until((start + Duration::from_secs_f64(seconds)).into()).await;
    let wall = start.elapsed().as_secs_f64();
    #[cfg(unix)]
    let after = usage()?;
    tokio::time::sleep(Duration::from_millis(60)).await;
    let tx = pair.client.udp_bytes_sent() - start_tx;
    let reverse = pair.server.udp_bytes_sent() - start_rx;
    *windows.last_mut().unwrap() = pair.client.udp_bytes_sent() - window_tx;
    assert_eq!(windows.iter().sum::<u64>(), tx);
    assert!(
        coded > 0
            && skipped_inputs + coded == FRAMES
            && coded == received
            && decoded > 0
            && tx >= codec_bytes as u64
    );
    let rate = |bytes: f64| bytes * 8.0 / seconds / 1000.0;
    let mut metrics = vec![
        metric("source_frames", FRAMES as f64, "frames", "neutral"),
        metric("encoded_frames", coded as f64, "frames", "higher"),
        metric("received_frames", received as f64, "frames", "higher"),
        metric("decoded_frames", decoded as f64, "frames", "higher"),
        metric("keyframes", keys as f64, "frames", "neutral"),
        metric("desktop_frames", desktop_frames as f64, "frames", "neutral"),
        metric(
            "h264_frames",
            (coded - desktop_frames - patch_frames - spatial_frames) as f64,
            "frames",
            "neutral",
        ),
        metric("codec_rate", rate(codec_bytes as f64), "kbps", "lower"),
        metric("forward_udp_rate", rate(tx as f64), "kbps", "lower"),
        metric("reverse_udp_rate", rate(reverse as f64), "kbps", "neutral"),
        metric("forward_udp_bytes", tx as f64, "bytes", "neutral"),
        metric("codec_bytes", codec_bytes as f64, "bytes", "neutral"),
        metric("first_packet", first_bytes as f64, "bytes", "lower"),
        metric("largest_packet", peak_bytes as f64, "bytes", "lower"),
        metric("wall_seconds", wall, "s", "neutral"),
        metric(
            "observed_decode_fps",
            decoded as f64 / wall,
            "fps",
            "higher",
        ),
        metric("on_time_frames", on_time as f64, "frames", "higher"),
        metric(
            "first_decoded",
            first.ok_or("no decoded picture")?.as_secs_f64() * 1000.0,
            "ms",
            "lower",
        ),
        metric(
            "longest_source_gap",
            max_gap.max(((FRAMES - 1) * 1_000_000 / FPS) as u64 - last_pts) as f64 / 1000.0,
            "ms",
            "lower",
        ),
        metric("luma_mse", quality.luma_mse(), "levels_squared", "lower"),
        metric(
            "chroma_mse",
            quality.chroma_mse(),
            "levels_squared",
            "lower",
        ),
    ];
    if scene == "typing" {
        metrics.push(metric(
            "correct_glyphs",
            quality.correct_glyphs() as f64,
            "glyphs",
            "higher",
        ));
        metrics.push(metric(
            "glyph_errors",
            quality.glyph_mismatches() as f64,
            "samples",
            "lower",
        ));
    }
    #[cfg(unix)]
    {
        metrics.push(metric(
            "fixture_cpu",
            (after.0 - before.0) * 100.0 / wall,
            "%_one_core",
            "lower",
        ));
        metrics.push(metric("fixture_peak_rss", after.1, "MiB", "lower"));
    }
    encode.metrics("encode", &mut metrics);
    if held_out {
        metrics.push(metric(
            "correct_overlay_frames",
            quality.correct_overlays as f64,
            "frames",
            "higher",
        ));
    }
    if let Some((mse, count)) = quality.trail_quality() {
        metrics.push(metric(
            "overlay_trail_luma_mse",
            mse,
            "levels_squared",
            "lower",
        ));
        metrics.push(metric(
            "overlay_trail_samples",
            count as f64,
            "samples",
            "neutral",
        ));
    }
    if let Some(display) = &quality.display {
        let (y, uv) = display.mse_with_delivered(&quality);
        metrics.push(metric("timeline_luma_mse", y, "levels_squared", "lower"));
        metrics.push(metric("timeline_chroma_mse", uv, "levels_squared", "lower"));
        metrics.push(metric(
            "held_source_frames",
            display.held_frames as f64,
            "frames",
            "lower",
        ));
        metrics.push(metric(
            "initial_no_picture_frames",
            display.waiting_for_first as f64,
            "frames",
            "lower",
        ));
    }
    transport.metrics("transport", &mut metrics);
    decode.metrics("decode", &mut metrics);
    total.metrics("scheduled_to_decode", &mut metrics);
    let mut context = json!({"width":W,"height":H,"source":"desktop-nv12-v1","pace":"scheduled","target_pace_hz":FPS,
        "requested":policy,"actual":policy,"transport":"quic.persistent.loopback","frame_count":FRAMES,
        "forward_udp_bytes_by_media_second":windows,"mode_changes":modes,"fixture_process_cpu_definition":"both peers, corpus generation and pixel verification; one core = 100%"});
    context["codec_open_ms"] = json!(codec_open.as_secs_f64() * 1000.0);
    if let Some(rows) = frame_trace {
        context["frame_trace"] = json!({"version":1, "frames":rows.iter().map(trace::Frame::record).collect::<Vec<_>>()});
    }
    if held_out {
        context["source"] = json!("desktop-motion-nv12-v1");
    }
    if layered {
        context["source"] = json!("desktop-layered-nv12-v1");
    }
    if let (Some(link), Some(before), Some(kbps)) = (&link, link_start, capacity) {
        let after = link.counters()?;
        context["transport"] = json!("quic.persistent.loopback.serialized_udp");
        let key_stats = match &codec {
            Codec::Hybrid(enc, _) => enc.key_compression_stats(),
            Codec::Desktop(enc, _) => enc.key_compression_stats(),
            Codec::H264(_, _) => None,
            #[cfg(all(target_os = "macos", feature = "videotoolbox"))]
            Codec::Stabilized(enc, _) => enc.inner().key_compression_stats(),
        };
        context["forward_link"] = json!({"capacity_kbps":kbps,"forwarded_udp_bytes":after.bytes-before.bytes,
            "key_budget_bytes":key_stats.map(|(budget,_)|budget),"smaller_keys":key_stats.map_or(0,|(_,count)|count),
            "forwarded_datagrams":after.packets-before.packets,"serialization_ns":after.serialization_ns-before.serialization_ns,
            "actual_service_ns":after.service_ns-before.service_ns,"reverse":"unshaped"});
    }
    #[cfg(all(target_os = "macos", feature = "videotoolbox"))]
    if let Some((encoder, decoder)) = match &codec {
        Codec::Hybrid(enc, dec) => Some((&**enc, &**dec)),
        Codec::Stabilized(enc, dec) => {
            let (update_budget, key_budget) = enc.budgets();
            context["viewport"] = json!({"format":"MVP1","moving_inputs":enc.moving_inputs,"uncertain_inputs":enc.uncertain_inputs,
                "shifted_decoded_frames":dec.shifted_outputs,"exact_updates":dec.exact_updates,
                "sampled_updates":dec.sampled_updates,"transmitted_updates":patch_frames,
                "spatial_keys":spatial_frames,"spatial_key_steps":dec.spatial_key_steps,
                "replaced_video_keys":enc.replaced_video_keys,"update_budget_bytes":update_budget,
                "key_budget_bytes":key_budget,"largest_update_bytes":peak_patch,"largest_spatial_key_bytes":peak_spatial_key});
            if let Some(stats) = enc.regional_stats() {
                context["viewport"]["format"] = json!("MVP1+MVR1");
                context["viewport"]["regional"] = json!({"detected_inputs":stats.detected_inputs,
                    "sent_updates":stats.frames,"decoded_updates":dec.decoded_regional_updates(),
                    "largest_field_bytes":stats.largest_field_bytes,"max_vectors":stats.max_vectors,
                    "budget_fallbacks":stats.budget_fallbacks,"repair_keys":stats.repair_keys,"tile_counts":stats.tile_counts,
                    "compressed_fields":stats.compressed_fields,"reference_format":"MVK2"});
            }
            Some((enc.inner(), dec.inner()))
        }
        _ => None,
    } {
        if let Some(proof) = encoder.hardware_evidence() {
            let (format, dimensions) = encoder.video_format();
            context["native_video"] = json!({"wire":format,"coded_dimensions":dimensions,"encoder_evidence":proof,
                "decoder_property_confirmed":decoder.hardware_decoder_active(),
                "rate_control_dropped_inputs":skipped_inputs,
                "verified_video_callback_frames":quality.native_callbacks,"last_decoded_source_pts_us":last_pts});
        }
    }
    if let Some(c) = quality.preview.take() {
        c.write(scene, policy, capacity)?;
        context["preview_replay"] = json!(true);
    }
    println!(
        "MRD_PERF_RESULT {}",
        json!({"scenario":format!("desktop.{scene}.{policy}"),"context":context,"metrics":metrics})
    );
    Ok(())
}
