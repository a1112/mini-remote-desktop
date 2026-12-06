use super::*;

#[test]
fn odd_viewport_and_padded_rows_preserve_luma_and_chroma_pairs() {
    let size = Nv12Size::new(18, 10).unwrap();
    let pitch = 24;
    let tight: Vec<u8> = (0..size.frame_len()).map(|n| (n * 37) as u8).collect();
    let mut padded = vec![0xf3; pitch * size.rows()];
    for (src, dst) in tight
        .chunks_exact(size.width)
        .zip(padded.chunks_exact_mut(pitch))
    {
        dst[..size.width].copy_from_slice(src);
    }
    let mut origin = Origin::default();
    origin.step(size, (-3, 7));
    let mut translated = vec![0; size.frame_len()];
    rotate_nv12(size, &padded, pitch, &mut translated, origin, false).unwrap();
    assert_eq!(translated[0], tight[7 * 18 + 15]);
    assert_eq!(
        &translated[180..182],
        &tight[180 + 3 * 18 + 14..180 + 3 * 18 + 16]
    );
    let mut restored = translated.clone();
    rotate_nv12(size, &translated, 18, &mut restored, origin, true).unwrap();
    assert_eq!(tight, restored);
    assert!(rotate_nv12(size, &padded[..200], pitch, &mut restored, origin, false).is_err());
}

#[test]
fn sparse_records_round_trip_both_planes_and_fail_atomically() {
    let size = Nv12Size::new(128, 96).unwrap();
    let old = vec![73; size.frame_len()];
    let mut new = old.clone();
    new[12..16].copy_from_slice(&[0, 1, 2, 3]);
    new[39 * 128 + 90] = 200;
    new[128 * 96 + 12..128 * 96 + 16].copy_from_slice(&[200, 20, 140, 100]);
    let mut writer = patch::Writer::new(1_000_000, 30).unwrap();
    let (step, bytes) = writer.encode(size, &old, &new).unwrap().unwrap();
    assert_eq!(step, 1);
    let mut reader = patch::Reader::new().unwrap();
    let mut received = old.clone();
    reader.apply(size, &mut received, 1, &bytes).unwrap();
    assert_eq!(received, new);
    let raw = zstd::bulk::decompress(&bytes, 8192).unwrap();
    for last_record in [
        &[0, 3, 0, 0, 0, 1, 1, 5][..],
        &[1, 63, 0, 0, 0, 2, 1, 4, 4, 4, 4],
        &[1, 30, 0],
    ] {
        let mut broken = raw.clone();
        broken.extend_from_slice(last_record);
        let payload = zstd::bulk::compress(&broken, 1).unwrap();
        let mut previous = old.clone();
        assert!(reader.apply(size, &mut previous, 1, &payload).is_err());
        assert_eq!(previous, old);
    }
    let (step, key) = writer
        .spatial_key(size, &old, 1000, patch::KeyFilter::Blocks)
        .unwrap()
        .unwrap();
    let mut frame = vec![0; size.frame_len()];
    reader
        .spatial_key(
            size,
            &mut frame,
            usize::from(step),
            &key,
            patch::KeyFilter::Blocks,
        )
        .unwrap();
    assert!(frame.iter().all(|v| *v == 72));
    let mut extra = key.clone();
    extra.extend_from_slice(&key);
    let retained = frame.clone();
    assert!(reader
        .spatial_key(
            size,
            &mut frame,
            usize::from(step),
            &extra,
            patch::KeyFilter::Blocks
        )
        .is_err());
    assert_eq!(frame, retained);
}

#[test]
fn high_contrast_edges_keep_a_finer_luma_grid_on_a_budgeted_patch() {
    let size = Nv12Size::new(256, 128).unwrap();
    let old = vec![120; size.frame_len()];
    let mut new = old.clone();
    let mut state = 997u32;
    for y in 0..32 {
        for x in 0..128 {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            new[y * 256 + x] = if x < 16 {
                16
            } else if x < 32 {
                235
            } else {
                (state >> 24) as u8
            };
        }
    }
    let mut writer = patch::Writer::new(36_000, 30).unwrap();
    let (step, encoded) = writer.encode(size, &old, &new).unwrap().unwrap();
    assert!(step > 4);
    let records = zstd::bulk::decompress(&encoded, 8192).unwrap();
    assert_ne!(records[0] & 0x80, 0);
    let mut reader = patch::Reader::new().unwrap();
    let mut image = old;
    reader
        .apply(size, &mut image, step.into(), &encoded)
        .unwrap();
    for y in 0..32 {
        assert!(image[y * 256..y * 256 + 16].iter().all(|p| *p == 16));
        assert!(image[y * 256 + 16..y * 256 + 32]
            .iter()
            .all(|p| p.abs_diff(235) <= 1));
    }
    assert_eq!(&image[256 * 128..], &new[256 * 128..]);
}

#[test]
fn gaps_require_a_fresh_reference_and_late_updates_cannot_replace_it() {
    let (w, h) = (640, 360);
    let size = Nv12Size::new(w, h).unwrap();
    let mut encoder = StabilizedEncoder::new(
        size,
        HybridEncoder::new(size, 30, 2_000_000).unwrap(),
        2_000_000,
        30,
    )
    .unwrap();
    encoder.set_spatial_key_budget(3500);
    let receiver = || StabilizedDecoder::new(size, HybridDecoder::new(size).unwrap()).unwrap();
    let mut dec = receiver();
    let mut legacy = HybridDecoder::new(size).unwrap();
    let map_w = w + 32;
    let mut seed = 7261u32;
    let map: Vec<u8> = (0..map_w * h)
        .map(|_| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 24) as u8
        })
        .collect();
    let mut frame =
        CapturedFrame::from_cpu(w, h, FramePixelFormat::Nv12, 0, vec![128; size.frame_len()]);
    let mut missed = Vec::new();
    for index in 0..7 {
        frame.timestamp_us = 1024 + index as u64 * 33333;
        for (y, row) in frame.data[..w * h].chunks_exact_mut(w).enumerate() {
            let pos = y * map_w + 2 * index;
            row.copy_from_slice(&map[pos..pos + w]);
        }
        let unit = encoder.encode(&frame, index == 4).unwrap().unwrap();
        let anchor = matches!(index, 0 | 4);
        assert_eq!(
            unit.mode,
            if anchor {
                Mode::SpatialKey
            } else {
                Mode::MotionPatch
            }
        );
        assert_eq!(unit.is_keyframe, anchor);
        assert!(legacy.decode(&unit.bytes).is_err());
        if index == 2 {
            missed = unit.bytes;
            continue;
        }
        if index == 3 {
            assert!(dec.decode(&unit.bytes).is_err());
            continue;
        }
        if index == 4 {
            let mut fresh = receiver();
            assert_eq!(
                fresh.decode(&unit.bytes).unwrap().unwrap().timestamp_us,
                frame.timestamp_us
            );
        }
        let mut wrong = unit.bytes.clone();
        wrong[4..6].copy_from_slice(&(w as u16).to_le_bytes());
        assert!(dec.decode(&wrong).is_err());
        let pic = dec.decode(&unit.bytes).unwrap().unwrap();
        assert_eq!(pic.timestamp_us, frame.timestamp_us);
        if !anchor {
            assert_eq!(pic.nv12[w - 2..w], frame.data[w - 2..w]);
            assert!(pic.native_timestamp.is_none());
        }
        if index == 4 {
            assert!(dec.decode(&missed).is_err());
        }
    }
    assert_eq!(dec.spatial_key_steps.values().sum::<usize>(), 2);
    assert_eq!(encoder.moving_inputs, 6);
    assert!(StabilizedDecoder::new(
        Nv12Size::new(64, 64).unwrap(),
        HybridDecoder::new(size).unwrap()
    )
    .is_err());
}
