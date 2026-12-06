use mrd_encode_openh264::OpenH264Encoder;
use mrd_pipeline_core::{CapturedFrame, FramePixelFormat, VideoEncoder};
use openh264::{decoder::Decoder, formats::YUVSource};

const W: usize = 1920;
const H: usize = 1080;
const FPS: usize = 30;
const FRAMES: usize = 8 * FPS;

// Deterministic text rows on a stationary background. The changing line and
// scroll use the same glyphs and contrast as the static document.
const DIGITS: [[u8; 5]; 10] = [
    [7, 5, 5, 5, 7],
    [2, 6, 2, 2, 7],
    [7, 1, 7, 4, 7],
    [7, 1, 7, 1, 7],
    [5, 5, 7, 1, 1],
    [7, 4, 7, 1, 7],
    [7, 4, 7, 5, 7],
    [7, 1, 1, 1, 1],
    [7, 5, 7, 5, 7],
    [7, 5, 7, 1, 7],
];

fn glyph(plane: &mut [u8], x: usize, y: usize, digit: usize) {
    for (row, bits) in DIGITS[digit].iter().enumerate() {
        for col in 0..3 {
            if bits & (4 >> col) != 0 {
                for dy in 0..2 {
                    let offset = (y + row * 2 + dy) * W + x + col * 2;
                    plane[offset..offset + 2].fill(35);
                }
            }
        }
    }
}

fn document() -> Vec<u8> {
    let mut rows = vec![224; W * H];
    for row in 0..38 {
        for col in 0..(45 + (row * 17 % 71)) {
            let digit = (col * 7 + row * 3 + col * row / 5) % DIGITS.len();
            glyph(&mut rows, 45 + col * 12, 68 + row * 25, digit);
        }
    }
    rows
}

struct Sample {
    bytes: usize,
    idrs: usize,
    decoded: usize,
}

fn measure(scene: &str, mut encoder: OpenH264Encoder) -> Sample {
    let page = document();
    let mut decoder = Decoder::new().unwrap();
    let mut frame =
        CapturedFrame::from_cpu(W, H, FramePixelFormat::Nv12, 0, vec![128; W * H * 3 / 2]);
    let luma = &mut frame.data[..W * H];
    luma.copy_from_slice(&page);
    let mut bytes = 0;
    let mut idrs = 0;
    let mut seen_digits = [false; FRAMES.div_ceil(5)];
    let mut decoded = 0;
    for idx in 0..FRAMES {
        let luma = &mut frame.data[..W * H];
        match scene {
            "typing" if idx % 5 == 0 => glyph(luma, 45 + idx / 5 * 12, 28, idx / 5 % 10),
            "scroll" => {
                let cut = idx * 5 % H * W;
                let split = luma.len() - cut;
                luma[..split].copy_from_slice(&page[cut..]);
                luma[split..].copy_from_slice(&page[..cut]);
            }
            "motion" => {
                for (y, row) in luma.chunks_exact_mut(W).enumerate() {
                    for (x, pixel) in row.iter_mut().enumerate() {
                        let (u, v) = (x + idx * 7, y + idx * 3);
                        *pixel = 24 + ((u / 3 ^ v / 2 ^ (u * v >> 8)) % 201) as u8;
                    }
                }
            }
            _ => {}
        }
        frame.timestamp_us = (idx * 1_000_000 / FPS) as u64;
        for au in encoder.encode(&frame).unwrap() {
            bytes += au.bytes.len();
            assert_eq!(au.timestamp_us, frame.timestamp_us);
            idrs += usize::from(au.is_keyframe);
            if let Some(pic) = decoder.decode(&au.bytes).unwrap() {
                assert_eq!(pic.dimensions(), (W, H));
                if scene == "typing" {
                    let digit = idx / 5;
                    // Check strokes and background inside the most recent glyph.
                    for (dy, bits) in DIGITS[digit % 10].iter().enumerate() {
                        for dx in 0..3 {
                            let x = 45 + digit * 12 + 2 * dx;
                            let y = 28 + 2 * dy;
                            let ink = pic.y()[y * pic.strides().0 + x] < 128;
                            assert_eq!(ink, bits & (4 >> dx) != 0, "glyph at frame {idx}");
                        }
                    }
                    seen_digits[digit] = true;
                }
                decoded += 1;
            }
        }
    }

    if scene == "typing" {
        assert!(seen_digits.iter().all(|seen| *seen));
    }
    Sample {
        bytes,
        idrs,
        decoded,
    }
}

#[test]
#[ignore = "1080p30 eight-second software encode/decode measurement for each scene"]
fn measure_desktop_scene_payload() {
    for scene in ["static", "typing", "scroll", "motion"] {
        let baseline = measure(
            scene,
            OpenH264Encoder::new_with_bitrate(W, H, FPS as u32, 8_000_000).unwrap(),
        );
        let adaptive = measure(
            scene,
            OpenH264Encoder::new_for_desktop(W, H, FPS as u32, 8_000_000).unwrap(),
        );
        for (policy, sample) in [("fixed", &baseline), ("adaptive", &adaptive)] {
            println!("scene={scene} policy={policy} payload_bytes={} kbps={:.1} decoded={}/{FRAMES} idrs={}",
                sample.bytes, sample.bytes as f64 * 8.0 * FPS as f64 / FRAMES as f64 / 1000.0,
                sample.decoded, sample.idrs);
        }
        assert!(baseline.decoded > 0 && adaptive.decoded + 2 >= baseline.decoded);
        match scene {
            "static" | "typing" => assert!(adaptive.bytes < baseline.bytes / 2),
            "scroll" => assert!(adaptive.bytes < baseline.bytes),
            "motion" => assert!(adaptive.idrs >= baseline.idrs.saturating_sub(1)),
            _ => unreachable!(),
        }
    }
}
