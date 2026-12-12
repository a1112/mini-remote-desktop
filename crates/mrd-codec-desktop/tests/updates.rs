use mrd_codec_desktop::{CodecError, DesktopDecoder, DesktopEncoder, Nv12Size};

#[allow(dead_code)]
#[path = "../../../tests/benchmarks/fixtures/desktop_scenes.rs"]
mod scenes;

#[test]
fn limited_capacity_compacts_independent_keys_without_changing_the_decoder_or_refresh() {
    let size = Nv12Size::new(scenes::W, scenes::H).unwrap();
    let mut reference = DesktopEncoder::new(size).unwrap();
    let mut limited = DesktopEncoder::new(size).unwrap();
    let mut fast_link = DesktopEncoder::new(size).unwrap();
    assert!(limited.set_link_capacity(0, 30).is_err());
    limited.set_link_capacity(500, 30).unwrap();
    fast_link.set_link_capacity(100_000, 30).unwrap();
    let mut pixels = vec![0; size.frame_len()];
    let corpus = scenes::DesktopCorpus::new();
    for (index, pts, force) in [
        (0, 0, false),
        (5, 33_333, false),
        (10, 66_666, true),
        (15, 4_066_666, false),
    ] {
        corpus.draw("typing", index, &mut pixels);
        let old = reference.encode(&pixels, pts, force).unwrap();
        let packet = limited.encode(&pixels, pts, force).unwrap();
        assert_eq!(
            fast_link.encode(&pixels, pts, force).unwrap().bytes,
            old.bytes
        );
        assert_eq!(packet.is_keyframe, old.is_keyframe);
        if old.is_keyframe {
            assert!(packet.bytes.len() < old.bytes.len());
            let mut fresh = DesktopDecoder::new(size).unwrap();
            let picture = fresh.decode(&packet.bytes).unwrap();
            assert_eq!(picture.timestamp_us, pts);
            assert!(picture.nv12 == pixels);
        } else {
            assert_eq!(packet.bytes, old.bytes);
        }
    }
    assert_eq!(limited.key_compression_stats(), Some((2083, 3)));
    assert_eq!(fast_link.key_compression_stats(), Some((416666, 0)));
}

const W: usize = 96;
const H: usize = 64;

fn picture() -> Vec<u8> {
    (0..W * H * 3 / 2)
        .map(|i| ((i * 17) ^ (i / W * 31) ^ (i >> 3)) as u8)
        .collect()
}

#[test]
fn key_repeat_and_chroma_only_edits_preserve_every_byte_and_timestamp() {
    let size = Nv12Size::new(W, H).unwrap();
    let mut enc = DesktopEncoder::new(size).unwrap();
    let mut dec = DesktopDecoder::new(size).unwrap();
    let mut pixels = picture();
    for seq in 0..4 {
        if seq == 2 {
            pixels[W * H + 123] ^= 0xff;
        }
        let pts = [0, 33_333, 66_667, 4_000_000][seq];
        let packet = enc.encode(&pixels, pts, false).unwrap().bytes;
        let out = dec.decode(&packet).unwrap();
        assert_eq!(
            (out.sequence, out.timestamp_us, out.is_keyframe),
            (seq as u64, pts, seq == 0 || seq == 3)
        );
        assert_eq!(out.nv12, pixels);
        if seq == 1 {
            assert_eq!(packet.len(), 25);
        }
    }
}

#[test]
fn missed_base_requires_key_and_replayed_or_reordered_frames_are_rejected() {
    let size = Nv12Size::new(W, H).unwrap();
    let mut enc = DesktopEncoder::new(size).unwrap();
    let mut dec = DesktopDecoder::new(size).unwrap();
    let mut pixels = picture();
    let key = enc.encode(&pixels, 10, false).unwrap().bytes;
    pixels[456] ^= 100;
    let missing = enc.encode(&pixels, 20, false).unwrap().bytes;
    pixels[789] ^= 42;
    let delta = enc.encode(&pixels, 30, false).unwrap().bytes;
    assert!(matches!(
        dec.decode(&missing),
        Err(CodecError::NeedKeyframe)
    ));
    dec.decode(&key).unwrap();
    assert!(matches!(dec.decode(&delta), Err(CodecError::NeedKeyframe)));
    let key2 = enc.encode(&pixels, 40, true).unwrap().bytes;
    assert_eq!(dec.decode(&key2).unwrap().nv12, pixels);
    assert!(dec.decode(&missing).is_err());
    assert!(dec.decode(&key2).is_err());
    assert!(enc.encode(&pixels, 39, false).is_err());
    assert_eq!(
        dec.decode(&enc.encode(&pixels, 50, false).unwrap().bytes)
            .unwrap()
            .sequence,
        4
    );
}

#[test]
fn prediction_handles_both_scroll_directions_uncovered_rows_and_independent_uv() {
    let size = Nv12Size::new(W, H).unwrap();
    let mut spans = DesktopEncoder::new(size).unwrap();
    spans.set_scroll_prediction(false);
    let mut enc = DesktopEncoder::new(size).unwrap();
    let mut dec = DesktopDecoder::new(size).unwrap();
    let mut pixels = picture();
    spans.encode(&pixels, 0, false).unwrap();
    dec.decode(&enc.encode(&pixels, 0, false).unwrap().bytes)
        .unwrap();
    for seq in 1..=6 {
        let (y, uv) = pixels.split_at_mut(W * H);
        if seq % 2 == 0 {
            y.rotate_right(3 * W);
            uv.rotate_left(W);
        } else {
            y.rotate_left(5 * W);
            uv.rotate_right(2 * W);
        }
        y[..W].fill(seq);
        uv[W..2 * W].fill(8 * seq);
        let naive = spans.encode(&pixels, seq as u64, false).unwrap().bytes;
        let packet = enc.encode(&pixels, seq as u64, false).unwrap().bytes;
        assert!(
            packet.len() < naive.len(),
            "scroll predictor must save bytes"
        );
        assert_eq!(dec.decode(&packet).unwrap().nv12, pixels);
    }
}

#[test]
fn malformed_updates_leave_previous_reference_intact() {
    let size = Nv12Size::new(W, H).unwrap();
    let mut enc = DesktopEncoder::new(size).unwrap();
    let mut dec = DesktopDecoder::new(size).unwrap();
    let mut pixels = picture();
    let key = enc.encode(&pixels, 0, false).unwrap().bytes;
    for n in 0..25 {
        assert!(dec.decode(&key[..n]).is_err());
    }
    dec.decode(&key).unwrap();
    pixels[100] ^= 44;
    let update = enc.encode(&pixels, 1, false).unwrap().bytes;
    let mut malformed = update.clone();
    malformed.extend_from_slice(&[0, 0]);
    assert!(dec.decode(&malformed).is_err());
    // A valid span followed by a truncated span must not partly apply the update.
    let mut wrong = update[..25].to_vec();
    let body = [1, 0, 0, 0, 0, 0, 0, 0, 1, 0, 250, 3];
    wrong.extend(zstd::bulk::compress(&body, 1).unwrap());
    assert!(dec.decode(&wrong).is_err());
    let mut wrong_size = update.clone();
    wrong_size[5] ^= 2;
    assert!(matches!(dec.decode(&wrong_size), Err(CodecError::Geometry)));
    assert_eq!(dec.decode(&update).unwrap().nv12, pixels);
}

#[test]
fn dimensions_and_output_sizes_are_bounded() {
    for (w, h) in [(1, 2), (3, 4), (1920, 1079), (4096, 4096), (usize::MAX, 2)] {
        assert!(Nv12Size::new(w, h).is_err());
    }
    let size = Nv12Size::new(2, 2).unwrap();
    let mut enc = DesktopEncoder::new(size).unwrap();
    assert!(enc.encode(&[0; 5], 0, false).is_err());
    let mut dec = DesktopDecoder::new(size).unwrap();
    for seq in 0..4u8 {
        let frame = [seq, 2, 3, 4, 5, seq];
        assert_eq!(
            dec.decode(&enc.encode(&frame, seq.into(), false).unwrap().bytes)
                .unwrap()
                .nv12,
            frame
        );
    }
    let mut bogus = vec![0; size.max_packet_len() + 1];
    bogus[..4].copy_from_slice(b"MDT1");
    assert!(dec.decode(&bogus).is_err());
}
