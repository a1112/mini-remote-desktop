#![cfg(all(target_os = "macos", feature = "realtime-h264"))]
use mrd_codec_videotoolbox::{RealtimeH264Decoder, RealtimeH264Encoder};
use mrd_pipeline_core::{CapturedFrame, DecodedFrameData, FramePixelFormat};
use std::time::Instant;

#[test]
fn reject_geometry_and_invalid_first_picture_before_a_session_opens() {
    assert!(RealtimeH264Decoder::new(4096, 4096).is_err());
    assert!(RealtimeH264Encoder::new(63, 64, 30, 500_000).is_err());
    let mut decoder = RealtimeH264Decoder::new(320, 180).unwrap();
    for bytes in [
        &[0, 0, 0, 1, 0x41, 0x80][..],
        &[],
        &[0xff, 0xff, 0xff, 0xff],
    ] {
        assert!(decoder.decode_frame(bytes, 0, true).is_err());
        assert!(!decoder.hardware_session_active());
    }
}

#[test]
#[ignore = "requires hardware low-latency encode and decode on macOS"]
fn real_callbacks_keep_irregular_pts_color_and_last_marker_on_reconnect() {
    let (w, h) = (640, 360);
    let mut encoder = RealtimeH264Encoder::new(w, h, 30, 2_000_000).unwrap();
    let mut decoder = RealtimeH264Decoder::new(w, h).unwrap();
    let mut frame =
        CapturedFrame::from_cpu(w, h, FramePixelFormat::Nv12, 0, vec![128; w * h * 3 / 2]);
    let start = Instant::now();
    for (i, pts) in [8073, 40124, 75177, 111900, 145203, 180410]
        .into_iter()
        .enumerate()
    {
        let reconnect = i == 3;
        if reconnect {
            decoder = RealtimeH264Decoder::new(w, h).unwrap();
        }
        frame.timestamp_us = pts;
        let marker = 32 + i as u8 * 32;
        frame.data[..w * h].fill(marker);
        for pair in frame.data[w * h..].chunks_exact_mut(2) {
            pair.copy_from_slice(&[82, 175]);
        }
        let au = encoder
            .encode_frame(&frame, reconnect)
            .unwrap()
            .expect("marked frame delivered");
        assert_eq!(au.timestamp_us, pts);
        if i == 0 || reconnect {
            assert!(au.is_keyframe);
            let sps = au
                .bytes
                .windows(6)
                .find(|n| n[0..4] == [0, 0, 0, 1] && n[4] & 31 == 7)
                .unwrap();
            assert_eq!(
                sps[5], 100,
                "low-latency encoder must actually output H.264 High"
            );
        }
        let picture = decoder
            .decode_frame(&au.bytes, au.timestamp_us, reconnect || i == 0)
            .unwrap();
        assert!(decoder.hardware_session_active());
        assert_eq!(
            (picture.width, picture.height, picture.timestamp_us),
            (w, h, pts)
        );
        let DecodedFrameData::CpuNv12 { data, pitch } = picture.data else {
            panic!("NV12 required")
        };
        assert!(data[pitch * (h / 2) + w / 2].abs_diff(marker) < 5);
        assert!(data[pitch * h].abs_diff(82) < 5 && data[pitch * h + 1].abs_diff(175) < 5);
        assert!(decoder.decode_frame(&au.bytes, pts, false).is_err());
    }
    eprintln!(
        "six marked callback frames including final picture in {:?}",
        start.elapsed()
    );
}
