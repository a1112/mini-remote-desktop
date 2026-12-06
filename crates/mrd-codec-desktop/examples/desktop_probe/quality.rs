use super::desktop_scenes::{DIGITS, FRAMES, H, W};
use openh264::{decoder::DecodedYUV, formats::YUVSource};

#[derive(Default)]
struct Errors {
    squared: u64,
    count: u64,
}

impl Errors {
    fn observe(&mut self, expected: u8, actual: u8) {
        self.squared += u64::from(expected.abs_diff(actual)).pow(2);
        self.count += 1;
    }

    fn mse(&self) -> f64 {
        self.squared as f64 / self.count as f64
    }
}

pub struct Quality {
    y: Errors,
    uv: Errors,
    correct_glyphs: [bool; FRAMES.div_ceil(5)],
    glyph_mismatches: usize,
}

impl Default for Quality {
    fn default() -> Self {
        Self {
            y: Errors::default(),
            uv: Errors::default(),
            correct_glyphs: [false; FRAMES.div_ceil(5)],
            glyph_mismatches: 0,
        }
    }
}

impl Quality {
    pub fn lossless(&mut self, index: usize, typing: bool, source: &[u8], decoded: &[u8]) {
        assert_eq!(decoded.len(), source.len());
        assert!(decoded == source, "lossless NV12 mismatch at frame {index}");
        // Equal weighting with the lossy grid when one trial switches codecs.
        let samples = |w: usize, h: usize| {
            ((w - index / 8 % 8).div_ceil(8) * (h - index % 8).div_ceil(8)) as u64
        };
        self.y.count += samples(W, H);
        self.uv.count += 2 * samples(W / 2, H / 2);
        if typing {
            self.glyph(index, decoded, W);
        }
    }

    pub fn h264(&mut self, index: usize, typing: bool, source: &[u8], pic: &DecodedYUV<'_>) {
        assert_eq!(pic.dimensions(), (W, H));
        let (ys, us, vs) = pic.strides();
        // Rotating 8x8 grid samples all spatial phases in 64 frames.
        for y in (index % 8..H).step_by(8) {
            for x in (index / 8 % 8..W).step_by(8) {
                self.y.observe(source[y * W + x], pic.y()[y * ys + x]);
            }
        }
        for y in (index % 8..H / 2).step_by(8) {
            for x in (index / 8 % 8..W / 2).step_by(8) {
                let p = W * H + y * W + 2 * x;
                self.uv.observe(source[p], pic.u()[y * us + x]);
                self.uv.observe(source[p + 1], pic.v()[y * vs + x]);
            }
        }
        if typing {
            self.glyph(index, pic.y(), ys);
        }
    }

    fn glyph(&mut self, index: usize, pixels: &[u8], stride: usize) {
        let digit = index / 5;
        let mut correct = true;
        for (dy, bits) in DIGITS[digit % 10].iter().enumerate() {
            for dx in 0..3 {
                let x = 45 + digit * 12 + dx * 2;
                let y = 28 + dy * 2;
                if (pixels[y * stride + x] < 128) != (bits & (4 >> dx) != 0) {
                    self.glyph_mismatches += 1;
                    correct = false;
                }
            }
        }
        self.correct_glyphs[digit] |= correct;
    }

    pub fn luma_mse(&self) -> f64 {
        self.y.mse()
    }
    pub fn chroma_mse(&self) -> f64 {
        self.uv.mse()
    }
    pub fn correct_glyphs(&self) -> usize {
        self.correct_glyphs.iter().filter(|&&v| v).count()
    }
    pub fn glyph_mismatches(&self) -> usize {
        self.glyph_mismatches
    }
}
