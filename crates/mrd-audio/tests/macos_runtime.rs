#![cfg(target_os = "macos")]
use mrd_audio::{AudioCapability, AudioPacket, CHANNELS, FRAMES_PER_PACKET, SAMPLE_RATE};
use std::{
    fs::OpenOptions,
    io::{BufWriter, Write},
    os::unix::fs::OpenOptionsExt,
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{atomic::Ordering, mpsc::RecvTimeoutError},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// Explicit native acceptance probe: plays a macOS system sound, captures it
/// through ScreenCaptureKit, validates wire frames and submits them to CoreAudio.
#[test]
#[ignore = "plays a test sound; requires a logged-in macOS desktop and screen recording permission"]
fn system_sound_capture_wire_roundtrip_and_native_playback() {
    let audio = mrd_kernel::BackendSource::Installed
        .capability::<AudioCapability>("audio", mrd_plugin_api::AUDIO)
        .expect("install the signed audio backend in the Cargo profile directory");
    let capture = (audio.start_capture)([11; 16]).expect("ScreenCaptureKit audio capture");
    let playback = (audio.start_playback)(Instant::now() + Duration::from_secs(8))
        .expect("CoreAudio playback");
    let mut sound = Command::new("afplay")
        .arg("/System/Library/Sounds/Glass.aiff")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("test sound");
    let deadline = Instant::now() + Duration::from_secs(4);
    let mut packets = 0_u64;
    let mut peak = 0_i32;
    while Instant::now() < deadline {
        if let Ok(captured) = capture.packets.recv_timeout(Duration::from_millis(50)) {
            let bytes = captured.packet.encode().unwrap();
            let packet = AudioPacket::decode(&bytes, [11; 16]).unwrap();
            peak = peak.max(
                packet
                    .samples
                    .iter()
                    .map(|sample| i32::from(*sample).abs())
                    .max()
                    .unwrap_or(0),
            );
            playback.buffer.lock().unwrap().push(packet);
            packets += 1;
        }
    }
    let _ = sound.kill();
    let _ = sound.wait();
    let buffer = playback.buffer.lock().unwrap();
    println!("system_audio packets={packets} peak_pcm16={peak} rendered_samples={} dropped_packets={} underruns={}", buffer.rendered_samples, buffer.dropped_packets, buffer.underrun_packets);
    assert!(packets > 20, "audio capture produced too few packets");
    assert!(peak > 100, "captured audio was silent");
    assert!(
        buffer.rendered_samples > 1920,
        "native output callback did not consume PCM"
    );
    assert!(
        playback.error.lock().unwrap().is_none(),
        "CoreAudio reported an output failure"
    );
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
}

struct TestTone {
    file: PathBuf,
    child: Option<Child>,
}

impl Drop for TestTone {
    fn drop(&mut self) {
        if let Some(child) = &mut self.child {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = std::fs::remove_file(&self.file);
    }
}

fn create_test_tone(path: PathBuf, seconds: u64) -> std::io::Result<TestTone> {
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    let tone = TestTone {
        file: path,
        child: None,
    };
    let mut writer = BufWriter::new(file);
    let samples = SAMPLE_RATE * seconds as u32;
    let payload_bytes = samples * 2;
    writer.write_all(b"RIFF")?;
    writer.write_all(&(36 + payload_bytes).to_le_bytes())?;
    writer.write_all(b"WAVEfmt ")?;
    writer.write_all(&16_u32.to_le_bytes())?;
    writer.write_all(&1_u16.to_le_bytes())?; // PCM
    writer.write_all(&1_u16.to_le_bytes())?; // mono
    writer.write_all(&SAMPLE_RATE.to_le_bytes())?;
    writer.write_all(&(SAMPLE_RATE * 2).to_le_bytes())?;
    writer.write_all(&2_u16.to_le_bytes())?;
    writer.write_all(&16_u16.to_le_bytes())?;
    writer.write_all(b"data")?;
    writer.write_all(&payload_bytes.to_le_bytes())?;
    let step = std::f64::consts::TAU * 440.0 / f64::from(SAMPLE_RATE);
    let ramp = f64::from(SAMPLE_RATE) * 0.025;
    for index in 0..samples {
        let gain = (f64::from(index.min(samples - index)) / ramp).min(1.0);
        let sample = (8192.0 * gain * (f64::from(index) * step).sin()) as i16;
        writer.write_all(&sample.to_le_bytes())?;
    }
    writer.flush()?;
    Ok(tone)
}

#[test]
#[ignore = "plays a low-volume test tone; requires MRD_PERF=1, Screen Recording and an audio output"]
fn signed_audio_capture_playout_performance() {
    if std::env::var("MRD_PERF").as_deref() != Ok("1") {
        return;
    }
    if !unsafe { CGPreflightScreenCaptureAccess() } {
        eprintln!("MRD_PERF_SKIP audio.macos.native: Screen Recording permission is unavailable");
        return;
    }
    let audio = mrd_kernel::BackendSource::Installed
        .capability::<AudioCapability>("audio", mrd_plugin_api::AUDIO)
        .expect("install the signed audio backend in the Cargo profile directory");
    let duration = std::env::var("MRD_PERF_SAMPLE_SECS").map_or(5, |value| {
        value
            .parse::<u64>()
            .expect("MRD_PERF_SAMPLE_SECS must be an integer")
    });
    assert!(
        (1..=30).contains(&duration),
        "sample duration must be 1–30 seconds"
    );
    let stream_id = [29; 16];
    let capture_started = Instant::now();
    let capture = match (audio.start_capture)(stream_id) {
        Ok(capture) => capture,
        Err(error) => {
            eprintln!(
                "MRD_PERF_SKIP audio.macos.native: ScreenCaptureKit audio unavailable: {error}"
            );
            return;
        }
    };
    let capture_start_ms = capture_started.elapsed().as_secs_f64() * 1000.0;
    let playback_started = Instant::now();
    let playback =
        match (audio.start_playback)(playback_started + Duration::from_secs(duration + 10)) {
            Ok(playback) => playback,
            Err(error) => {
                eprintln!(
                    "MRD_PERF_SKIP audio.macos.native: CoreAudio output unavailable: {error}"
                );
                return;
            }
        };
    let playback_start_ms = playback_started.elapsed().as_secs_f64() * 1000.0;
    // CoreAudio still drains and renders the playout buffer. Muting its output
    // keeps the low-volume generated stimulus as the only added audible sound.
    playback.muted.store(true, Ordering::Release);
    let generation_start = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let mut tone = create_test_tone(
        std::env::temp_dir().join(format!(
            "mrd-perf-tone-{}-{generation_start}.wav",
            std::process::id()
        )),
        duration + 2,
    )
    .expect("generate test tone");
    tone.child = Some(
        Command::new("/usr/bin/afplay")
            .args(["-v", "0.05"])
            .arg(&tone.file)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("start low-volume reference tone"),
    );

    let warmup_deadline = Instant::now() + Duration::from_millis(500);
    while let Some(remaining) = warmup_deadline.checked_duration_since(Instant::now()) {
        match capture.packets.recv_timeout(remaining) {
            Ok(captured) => playback.buffer.lock().unwrap().push(captured.packet),
            Err(RecvTimeoutError::Timeout) => break,
            Err(RecvTimeoutError::Disconnected) => panic!("audio capture stopped during warm-up"),
        }
    }
    let (initial_rendered, initial_dropped, initial_underruns) = {
        let buffer = playback.buffer.lock().unwrap();
        (
            buffer.rendered_samples,
            buffer.dropped_packets,
            buffer.underrun_packets,
        )
    };
    let started = Instant::now();
    let deadline = started + Duration::from_secs(duration);
    let mut packets = 0_u64;
    let mut peak = 0_i32;
    let mut missing = 0_u64;
    let mut previous = None::<(u64, Instant)>;
    let mut jitter_ms = Vec::new();
    let mut buffered_ms = Vec::new();
    let packet_interval = FRAMES_PER_PACKET as f64 / f64::from(SAMPLE_RATE);
    while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
        let captured = match capture.packets.recv_timeout(remaining) {
            Ok(captured) => captured,
            Err(RecvTimeoutError::Timeout) => break,
            Err(RecvTimeoutError::Disconnected) => {
                panic!("audio capture stopped during measurement")
            }
        };
        let packet = AudioPacket::decode(&captured.packet.encode().unwrap(), stream_id).unwrap();
        peak = peak.max(
            packet
                .samples
                .iter()
                .map(|sample| i32::from(*sample).abs())
                .max()
                .unwrap(),
        );
        if let Some((sequence, previous_at)) = previous {
            let gap = packet.sequence.saturating_sub(sequence);
            missing += gap.saturating_sub(1);
            let observed = captured
                .captured_at
                .saturating_duration_since(previous_at)
                .as_secs_f64();
            jitter_ms.push((observed - packet_interval * gap as f64).abs() * 1000.0);
        }
        previous = Some((packet.sequence, captured.captured_at));
        let mut buffer = playback.buffer.lock().unwrap();
        buffer.push(packet);
        buffered_ms.push(buffer.buffered_frames() as f64 / f64::from(SAMPLE_RATE) * 1000.0);
        packets += 1;
    }
    let elapsed = started.elapsed().as_secs_f64();
    assert!(
        tone.child.as_mut().unwrap().try_wait().unwrap().is_none(),
        "reference tone ended before measurement completed"
    );
    let buffer = playback.buffer.lock().unwrap();
    let rendered = buffer.rendered_samples - initial_rendered;
    let dropped = buffer.dropped_packets - initial_dropped;
    let underruns = buffer.underrun_packets - initial_underruns;
    assert!(
        playback.error.lock().unwrap().is_none(),
        "CoreAudio reported an output failure"
    );
    assert!(packets > 20 && peak > 20, "reference tone was not captured");
    assert!(rendered > 1920, "CoreAudio did not consume PCM");
    let percentile = |values: &mut [f64], p: f64| {
        values.sort_by(f64::total_cmp);
        values[(values.len() as f64 * p).ceil() as usize - 1]
    };
    println!(
        concat!(
            "MRD_PERF_RESULT {{\"scenario\":\"audio.macos.native\",\"metrics\":[",
            "{{\"name\":\"capture_startup\",\"value\":{:.6},\"unit\":\"ms\",\"direction\":\"lower\"}},",
            "{{\"name\":\"playback_startup\",\"value\":{:.6},\"unit\":\"ms\",\"direction\":\"lower\"}},",
            "{{\"name\":\"measurement_duration\",\"value\":{:.6},\"unit\":\"s\"}},",
            "{{\"name\":\"captured_packets\",\"value\":{},\"unit\":\"packets\"}},",
            "{{\"name\":\"capture_rate\",\"value\":{:.6},\"unit\":\"packets/s\",\"direction\":\"higher\"}},",
            "{{\"name\":\"playback_rate\",\"value\":{:.6},\"unit\":\"frames/s\",\"direction\":\"higher\"}},",
            "{{\"name\":\"callback_jitter_p95\",\"value\":{:.6},\"unit\":\"ms\",\"direction\":\"lower\"}},",
            "{{\"name\":\"playout_buffer_depth_p95\",\"value\":{:.6},\"unit\":\"ms\",\"direction\":\"lower\"}},",
            "{{\"name\":\"missing_capture_packets\",\"value\":{},\"unit\":\"packets\",\"direction\":\"lower\"}},",
            "{{\"name\":\"playout_dropped_packets\",\"value\":{},\"unit\":\"packets\",\"direction\":\"lower\"}},",
            "{{\"name\":\"playout_underruns\",\"value\":{},\"unit\":\"packets\",\"direction\":\"lower\"}}],",
            "\"context\":{{\"reference_tone_hz\":440,\"afplay_volume\":0.05,\"playback_muted\":true,\"sample_rate_hz\":48000,\"channels\":2,\"frames_per_packet\":240}}}}"
        ),
        capture_start_ms, playback_start_ms, elapsed, packets, packets as f64 / elapsed,
        rendered as f64 / CHANNELS as f64 / elapsed,
        percentile(&mut jitter_ms, 0.95), percentile(&mut buffered_ms, 0.95), missing, dropped, underruns,
    );
}
