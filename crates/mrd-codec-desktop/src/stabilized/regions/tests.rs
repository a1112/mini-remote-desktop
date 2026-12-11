use super::*;
use crate::hybrid::{HybridDecoder, HybridEncoder};
use crate::stabilized::{StabilizedDecoder, StabilizedEncoder};
use mrd_pipeline_core::{CapturedFrame, FramePixelFormat};

fn noise(length: usize) -> Vec<u8> {
    let mut s = 20261206u32;
    (0..length)
        .map(|_| {
            s = s.wrapping_mul(1664525).wrapping_add(1013904223);
            (s >> 24) as u8
        })
        .collect()
}

#[test]
fn compact_rows_reconstruct_each_signed_vector_on_partial_nv12_cells() {
    let size = Nv12Size::new(98, 50).unwrap();
    let f = Field {
        motions: vec![
            Motion { x: -3, y: 5 },
            Motion { x: 7, y: -4 },
            Motion { x: 0, y: 0 },
        ],
        cells: vec![0, 0, 1, 2, 0, 0, 1, 2, 1, 2, 2, 2, 1, 2, 2, 2],
    };
    let mut packed = vec![];
    f.pack(size, &mut packed);
    let mut read = Field::default();
    read.unpack(size, &packed).unwrap();
    assert_eq!(f.cells, read.cells);
    assert_eq!(f.motions, read.motions);
    let source = noise(size.frame_len());
    let mut actual = vec![0; source.len()];
    read.predict(size, &source, &mut actual);
    for (c, offset) in [(1, 0), (2, size.width * size.height)] {
        let (w, h) = (size.width / c, size.height / c);
        for y in 0..h {
            for x in 0..w {
                let idx = f.cells[(c * y / CELL_H) * 4 + c * x / CELL_W] as usize;
                let motion = f.motions[idx];
                let u = (x as i32 + i32::from(motion.x).div_euclid(c as i32)).rem_euclid(w as i32)
                    as usize;
                let v = (y as i32 + i32::from(motion.y).div_euclid(c as i32)).rem_euclid(h as i32)
                    as usize;
                let dst = offset + (y * w + x) * c;
                let src = offset + (v * w + u) * c;
                assert_eq!(&actual[dst..dst + c], &source[src..src + c]);
            }
        }
    }
    for i in [0, 1, 5, packed.len() - 1] {
        assert!(read.unpack(size, &packed[..i]).is_err());
    }
    let mut extra = packed.clone();
    extra.push(0);
    assert!(read.unpack(size, &extra).is_err());
    for (idx, value) in [(0, 9u8), (1, 25), (7, 0), (9, 0), (9, 255), (10, 4)] {
        let mut corrupt = packed.clone();
        corrupt[idx] = value;
        assert!(read.unpack(size, &corrupt).is_err());
    }
}

fn paint(frame: &mut CapturedFrame, map: &[u8], index: usize, two: bool) {
    let (w, h) = (frame.width, frame.height);
    let atlas_w = w + 128;
    for y in 0..h {
        for x in 0..w {
            let (dx, dy, offset) = if two && x >= w * 2 / 5 + 3 {
                (4, 2, 44)
            } else {
                (-6, 4, 0)
            };
            let sx = (x as i32 + dx * index as i32 + offset).rem_euclid(atlas_w as i32) as usize;
            let sy = (y as i32 + dy * index as i32).rem_euclid(h as i32) as usize;
            frame.data[y * w + x] = map[sy * atlas_w + sx];
        }
    }
    frame.timestamp_us = 100 + index as u64 * 33_333;
}

#[test]
fn estimation_uses_independent_pixel_motion_and_declines_one_shift_or_a_cut() {
    let (w, h) = (512, 256);
    let size = Nv12Size::new(w, h).unwrap();
    let map = noise((w + 128) * h);
    let mut a =
        CapturedFrame::from_cpu(w, h, FramePixelFormat::Nv12, 0, vec![128; size.frame_len()]);
    let mut b =
        CapturedFrame::from_cpu(w, h, FramePixelFormat::Nv12, 0, vec![128; size.frame_len()]);
    let mut field = Field::default();
    for two in [false, true] {
        paint(&mut a, &map, 3, two);
        paint(&mut b, &map, 4, two);
        assert_eq!(field.estimate(size, &a.data, &b.data), two);
    }
    assert_eq!(field.motions.len(), 2);
    let mut predicted = vec![0; size.frame_len()];
    field.predict(size, &a.data, &mut predicted);
    for (x, y) in [(67, 61), (391, 171)] {
        let i = y * w + x;
        assert_eq!(predicted[i..i + 8], b.data[i..i + 8]);
    }
    assert!(!field.estimate(size, &a.data, &vec![91; size.frame_len()]));
}

#[test]
fn loss_reorder_and_corruption_preserve_regional_reference_until_a_new_key() {
    let (w, h) = (640, 360);
    let size = Nv12Size::new(w, h).unwrap();
    let mut enc = StabilizedEncoder::new(
        size,
        HybridEncoder::new(size, 30, 2_000_000).unwrap(),
        2_000_000,
        30,
    )
    .unwrap();
    enc.enable_regional_motion().unwrap();
    enc.set_spatial_key_budget(3500);
    let receiver = || {
        let mut d = StabilizedDecoder::new(size, HybridDecoder::new(size).unwrap()).unwrap();
        d.enable_regional_motion().unwrap();
        d
    };
    let mut dec = receiver();
    let mut old = StabilizedDecoder::new(size, HybridDecoder::new(size).unwrap()).unwrap();
    let mut frame =
        CapturedFrame::from_cpu(w, h, FramePixelFormat::Nv12, 0, vec![128; size.frame_len()]);
    let map = noise((w + 128) * h);
    let mut gap = vec![];
    for i in 0..8 {
        paint(&mut frame, &map, i, true);
        if i >= 6 {
            frame.data.fill(93);
        }
        let u = enc.encode(&frame, i == 4).unwrap().unwrap();
        if i == 0 || i == 4 {
            assert!(u.is_keyframe);
            assert_eq!(&u.bytes[8..12], b"MVK2");
            assert!(old.decode(&u.bytes).is_err());
            let mut fresh = receiver();
            assert_eq!(
                fresh.decode(&u.bytes).unwrap().unwrap().timestamp_us,
                frame.timestamp_us
            );
        } else if i < 6 {
            assert!(u.bytes.starts_with(MAGIC));
            assert!(!u.is_keyframe);
            assert!(old.decode(&u.bytes).is_err());
        }
        if i == 2 {
            gap = u.bytes;
            continue;
        }
        if i == 3 {
            assert!(dec.decode(&u.bytes).is_err());
            continue;
        }
        if i == 5 {
            for (offset, value) in [(4, 0xff), (8, 0xff), (24, 0xff), (25, 0xff), (29, 0xff)] {
                let mut broken = u.bytes.clone();
                broken[offset] = value;
                assert!(dec.decode(&broken).is_err());
            }
            let mut truncated = u.bytes.clone();
            truncated.pop();
            assert!(dec.decode(&truncated).is_err());
        }
        let pic = dec.decode(&u.bytes).unwrap().unwrap();
        assert_eq!(pic.timestamp_us, frame.timestamp_us);
        if i >= 6 {
            assert_eq!(pic.mode, Mode::Desktop);
            assert_eq!(pic.nv12, frame.data);
        }
        if i == 4 {
            assert!(dec.decode(&gap).is_err());
        }
    }
    assert!(enc.enable_regional_motion().is_err());
    assert_eq!(dec.decoded_regional_updates(), 2);
    assert_eq!(enc.regional_stats().unwrap().frames, 4);
}

#[test]
fn repeated_repairs_fit_the_update_budget_and_retain_current_timestamps() {
    let (w, h) = (640, 360);
    let size = Nv12Size::new(w, h).unwrap();
    let mut enc = StabilizedEncoder::new(
        size,
        HybridEncoder::new(size, 30, 2_000_000).unwrap(),
        36_000,
        30,
    )
    .unwrap();
    let mut dec = StabilizedDecoder::new(size, HybridDecoder::new(size).unwrap()).unwrap();
    enc.enable_regional_motion().unwrap();
    dec.enable_regional_motion().unwrap();
    enc.set_spatial_key_budget(3500);
    let mut frame =
        CapturedFrame::from_cpu(w, h, FramePixelFormat::Nv12, 0, vec![128; size.frame_len()]);
    let map = noise((w + 128) * h);
    for i in 0..6 {
        paint(&mut frame, &map, i, true);
        let unit = enc.encode(&frame, false).unwrap().unwrap();
        if i > 0 {
            assert!(unit.bytes.len() <= enc.budgets().0);
        }
        assert_eq!(
            dec.decode(&unit.bytes).unwrap().unwrap().timestamp_us,
            frame.timestamp_us
        );
    }
    assert!(enc.regional_stats().unwrap().repair_keys > 0);
}

#[test]
fn filters_centres_edges_and_uv_independently_for_partial_reference_blocks() {
    let size = Nv12Size::new(10, 6).unwrap();
    let raster = [0, 80, 160, 40, 120, 200, 20, 220, 100, 100];
    let compressed = zstd::bulk::compress(&raster, 1).unwrap();
    let mut r = patch::Reader::new().unwrap();
    let mut out = vec![0; size.frame_len()];
    r.spatial_key(size, &mut out, 4, &compressed, patch::KeyFilter::Linear)
        .unwrap();
    assert_eq!((out[0], out[3], out[33], out[59]), (0, 30, 50, 200));
    assert_eq!(&out[60..62], &[20, 220]);
    assert_eq!(&out[68..70], &[100, 100]);
    let flat = zstd::bulk::compress(&[70, 85, 192], 1).unwrap();
    assert!(r
        .spatial_key(size, &mut out, 64, &flat, patch::KeyFilter::Blocks)
        .is_err());
    r.spatial_key(size, &mut out, 64, &flat, patch::KeyFilter::Linear)
        .unwrap();
    assert!(out[..60].iter().all(|p| *p == 70));
    assert!(out[60..].chunks_exact(2).all(|p| p == [85, 192]));
}
