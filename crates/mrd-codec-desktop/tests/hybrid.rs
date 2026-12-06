#![cfg(feature = "hybrid")]
use mrd_codec_desktop::{
    hybrid::{HybridDecoder, HybridEncoder, Mode, Picture},
    Nv12Size,
};
use mrd_pipeline_core::{CapturedFrame, FramePixelFormat};

#[test]
fn picture_content_switches_modes_at_keys_and_resumes_exact_nv12() {
    verify_switches(HybridEncoder::new, HybridDecoder::new, false);
}

#[cfg(all(target_os = "macos", feature = "videotoolbox"))]
#[test]
#[ignore = "requires low-latency VideoToolbox hardware"]
fn hardware_high_switches_at_idr_and_a_fresh_receiver_recovers() {
    verify_switches(
        |size, fps, bps| {
            HybridEncoder::new_videotoolbox(
                size,
                fps,
                bps,
                mrd_codec_desktop::hybrid::VideoResolution::Full,
            )
        },
        |size| {
            HybridDecoder::new_videotoolbox(size, mrd_codec_desktop::hybrid::VideoResolution::Full)
        },
        true,
    );
}

fn verify_switches(
    encoder: fn(
        Nv12Size,
        u32,
        u32,
    ) -> Result<HybridEncoder, mrd_codec_desktop::hybrid::HybridError>,
    decoder: fn(Nv12Size) -> Result<HybridDecoder, mrd_codec_desktop::hybrid::HybridError>,
    native: bool,
) {
    let (w, h) = (640, 360);
    let size = Nv12Size::new(w, h).unwrap();
    let mut enc = encoder(size, 30, 2_000_000).unwrap();
    let mut dec = decoder(size).unwrap();
    let mut frame =
        CapturedFrame::from_cpu(w, h, FramePixelFormat::Nv12, 0, vec![96; size.frame_len()]);
    let mut seed = 20261206_u32;
    let mut modes = Vec::new();
    let mut recoveries = Vec::new();
    let mut need_recovery = false;
    let mut last_decoded = None;
    for idx in 0..48 {
        frame.timestamp_us = idx * 1_000_000 / 30;
        if (8..24).contains(&idx) {
            for v in &mut frame.data {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                *v = (seed >> 24) as u8;
            }
        } else {
            frame.data.fill(96);
        }
        if idx == 12 || idx == 44 {
            dec = decoder(size).unwrap();
            need_recovery = true;
        }
        let Some(unit) = enc.encode(&frame, idx == 12 || idx == 44).unwrap() else {
            continue;
        };
        let mut incompatible = unit.bytes.clone();
        incompatible[..4].copy_from_slice(if native { b"MDH1" } else { b"MDH2" });
        assert!(dec.decode(&incompatible).is_err());
        if modes.last() != Some(&unit.mode) {
            assert!(unit.is_keyframe);
            modes.push(unit.mode);
        }
        if need_recovery {
            assert!(unit.is_keyframe);
            recoveries.push(unit.mode);
            need_recovery = false;
        }
        let image = dec.decode(&unit.bytes).unwrap().unwrap();
        last_decoded = Some(idx);
        assert_eq!(image.timestamp_us, frame.timestamp_us);
        #[cfg(all(target_os = "macos", feature = "videotoolbox"))]
        if native && unit.mode == Mode::H264 {
            assert!(
                matches!(&image.picture, Picture::VideoToolbox(p) if p.timestamp_us==frame.timestamp_us)
            );
        }
        if let Picture::Desktop(d) = image.picture {
            assert!(unit.bytes.len() <= 65_536);
            assert_eq!(d.nv12, frame.data);
        }
    }
    assert_eq!(modes, [Mode::Desktop, Mode::H264, Mode::Desktop]);
    assert_eq!(recoveries, [Mode::H264, Mode::Desktop]);
    assert_eq!(last_decoded, Some(47));
    assert!(dec.flush_video().unwrap().is_empty());
}

#[cfg(all(target_os = "macos", feature = "videotoolbox"))]
#[test]
fn two_native_resolutions_reject_each_others_even_lossless_packets() {
    use mrd_codec_desktop::hybrid::VideoResolution;
    let size = Nv12Size::new(64, 64).unwrap();
    let frame = CapturedFrame::from_cpu(
        64,
        64,
        FramePixelFormat::Nv12,
        0,
        vec![77; size.frame_len()],
    );
    let mut portable = HybridEncoder::new(size, 30, 500_000).unwrap();
    let original = portable.encode(&frame, false).unwrap().unwrap().bytes;
    for (resolution, signature) in [
        (VideoResolution::Full, b"MDH2"),
        (VideoResolution::Half, b"MDH3"),
    ] {
        let mut decoder = HybridDecoder::new_videotoolbox(size, resolution).unwrap();
        for wrong in [b"MDH1", b"MDH2", b"MDH3"]
            .into_iter()
            .filter(|id| *id != signature)
        {
            let mut bytes = original.clone();
            bytes[..4].copy_from_slice(wrong);
            assert!(decoder.decode(&bytes).is_err());
        }
        let mut bytes = original.clone();
        bytes[..4].copy_from_slice(signature);
        assert!(
            matches!(decoder.decode(&bytes).unwrap().unwrap().picture,Picture::Desktop(d) if d.nv12==frame.data)
        );
    }
    assert!(
        HybridDecoder::new_videotoolbox(Nv12Size::new(66, 64).unwrap(), VideoResolution::Half)
            .is_err()
    );
}

#[test]
fn invalid_mode_timestamp_and_predictive_first_packets_do_not_advance_the_decoder() {
    let size = Nv12Size::new(64, 64).unwrap();
    let mut enc = HybridEncoder::new(size, 30, 1_000_000).unwrap();
    let mut dec = HybridDecoder::new(size).unwrap();
    let mut frame = CapturedFrame::from_cpu(
        64,
        64,
        FramePixelFormat::Nv12,
        0,
        vec![90; size.frame_len()],
    );
    let first = enc.encode(&frame, false).unwrap().unwrap();
    frame.timestamp_us += 33_333;
    let delta = enc.encode(&frame, false).unwrap().unwrap();
    assert!(dec.decode(&delta.bytes).is_err());
    let mut bad = first.bytes.clone();
    bad[4] = 42;
    assert!(dec.decode(&bad).is_err());
    bad = first.bytes.clone();
    bad[5] = 12;
    assert!(dec.decode(&bad).is_err());
    let mut video = first.bytes[..13].to_vec();
    video[4] = 1;
    video.extend_from_slice(&[0, 0, 1, 0x41, 0x80]);
    assert!(dec.decode(&video).is_err());
    dec.decode(&first.bytes).unwrap().unwrap();
    assert!(dec.decode(&first.bytes).is_err());
    assert_eq!(
        dec.decode(&delta.bytes).unwrap().unwrap().timestamp_us,
        33_333
    );
}
