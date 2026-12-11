use super::media_access_unit::LanAccessUnitCodec;
use super::media_receiver_decoder::create_lan_video_decoder_for;
use super::media_sender::create_lan_encoder;
use mrd_ipc::MediaProfile;
use mrd_kernel::BackendSource;
use mrd_pipeline_core::{CapturedFrame, FramePixelFormat, VideoCodec};
use serde_json::json;
use std::time::{Duration, Instant};

#[path = "../../../../tests/benchmarks/fixtures/desktop_scenes.rs"]
mod scenes;
use scenes::{DesktopCorpus, FPS, FRAMES, H, W};

const BITRATE: u32 = 500_000;

#[test]
#[ignore = "local comparison with the installed signed macOS codec backends"]
fn compare_native_desktop_codecs() {
    let corpus = DesktopCorpus::new();
    for scene in ["static", "typing", "scroll", "motion"] {
        for (name, codec, decoder_backend) in [
            ("h264", VideoCodec::H264, "videotoolbox"),
            ("hevc", VideoCodec::Hevc, "videotoolbox_hevc"),
            ("av1", VideoCodec::Av1, "libaom_av1"),
        ] {
            let profile = MediaProfile {
                codec: name.into(),
                width: W as u32,
                height: H as u32,
                fps: FPS as u32,
                bitrate_mbps: BITRATE.div_ceil(1_000_000),
                ..MediaProfile::default()
            };
            let backends = BackendSource::Installed;
            let mut sender = create_lan_encoder(
                &backends,
                LanAccessUnitCodec::from_profile(&profile),
                W,
                H,
                FPS as u32,
                BITRATE,
                &profile,
                false,
            )
            .unwrap();
            let mut decoder = create_lan_video_decoder_for(&backends, decoder_backend).unwrap();
            let mut frame =
                CapturedFrame::from_cpu(W, H, FramePixelFormat::Nv12, 0, vec![0; W * H * 3 / 2]);
            let mut reference = frame.data.clone();
            let mut encoded = 0;
            let mut decoded = 0;
            let mut bytes = 0;
            let mut steady_bytes = 0;
            let mut keyframes = 0;
            let mut squared_error = 0u64;
            let mut enc_time = Duration::ZERO;
            let mut dec_time = Duration::ZERO;
            let start = Instant::now();
            // Allow asynchronous hardware to emit the last measured frames.
            // Padding contributes neither payload bytes nor samples to PSNR.
            for index in 0..FRAMES + FPS {
                if index < FRAMES {
                    corpus.draw(scene, index, &mut frame.data);
                }
                frame.timestamp_us = index as u64 * 1_000_000 / FPS as u64;
                let before = Instant::now();
                let units = sender.encoder.encode(&frame).unwrap();
                if index < FRAMES {
                    enc_time += before.elapsed();
                }
                for unit in units {
                    if encoded == FRAMES {
                        break;
                    }
                    assert_eq!(unit.codec, codec);
                    assert_eq!(unit.timestamp_us, encoded as u64 * 1_000_000 / FPS as u64);
                    if encoded == 0 {
                        assert!(unit.is_keyframe);
                    }
                    if encoded >= 2 * FPS {
                        steady_bytes += unit.bytes.len();
                    }
                    keyframes += usize::from(unit.is_keyframe);
                    encoded += 1;
                    bytes += unit.bytes.len();
                    let before = Instant::now();
                    decoder.push_access_unit(&unit.bytes).unwrap();
                    dec_time += before.elapsed();
                }
                let before = Instant::now();
                let frames = decoder.drain_decoded_frames();
                dec_time += before.elapsed();
                for out in frames {
                    assert!(decoded < encoded);
                    assert_eq!((out.width, out.height), (W, H));
                    corpus.draw(scene, decoded, &mut reference);
                    let (nv12, pitch) = out.cpu_nv12().unwrap();
                    for (a, b) in nv12
                        .chunks_exact(pitch)
                        .take(H)
                        .zip(reference.chunks_exact(W))
                    {
                        squared_error += a[..W]
                            .iter()
                            .zip(b)
                            .map(|(&x, &y)| u64::from(u8::abs_diff(x, y)).pow(2))
                            .sum::<u64>();
                    }
                    decoded += 1;
                }
                if decoded == FRAMES {
                    break;
                }
                // The hardware rate controller expects live capture cadence.
                let deadline = start + Duration::from_secs_f64((index + 1) as f64 / FPS as f64);
                std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
            }
            assert_eq!((encoded, decoded), (FRAMES, FRAMES), "{scene}/{name}");
            let mse = squared_error as f64 / (W * H * decoded) as f64;
            println!(
                "MRD_CODEC_COMPARISON {}",
                json!({
                    "scene": scene, "codec": name, "encoder": sender.backend, "decoder": decoder_backend,
                    "width": W, "height": H, "fps": FPS, "target_bps": BITRATE,
                    "frames_encoded": encoded, "frames_decoded": decoded, "payload_bytes": bytes, "keyframes": keyframes,
                    "payload_kbps": bytes as f64 * 8.0 * FPS as f64 / (1000.0 * decoded as f64),
                    "after_2s_kbps": steady_bytes as f64 * 8.0 * FPS as f64 / (1000.0 * (decoded-2*FPS) as f64),
                    "psnr_y_db": (mse > 0.0).then(|| 10.0*(255.0_f64.powi(2)/mse).log10()),
                    "encode_call_ms_per_frame": enc_time.as_secs_f64()*1000.0/decoded as f64,
                    "decode_call_ms_per_frame": dec_time.as_secs_f64()*1000.0/decoded as f64,
                    "wall_seconds": start.elapsed().as_secs_f64(),
                })
            );
        }
    }
}
