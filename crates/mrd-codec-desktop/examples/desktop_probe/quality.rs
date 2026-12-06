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

#[derive(Default)]
struct GridErrors {
    y: Errors,
    uv: Errors,
}

impl GridErrors {
    fn sample(
        &mut self,
        index: usize,
        source: &[u8],
        luma: &[u8],
        stride: usize,
        chroma: impl Fn(usize, usize) -> (u8, u8),
    ) {
        // Rotating 8x8 grid samples all spatial phases in 64 frames.
        for y in (index % 8..H).step_by(8) {
            for x in (index / 8 % 8..W).step_by(8) {
                self.y.observe(source[y * W + x], luma[y * stride + x]);
            }
        }
        for y in (index % 8..H / 2).step_by(8) {
            for x in (index / 8 % 8..W / 2).step_by(8) {
                let p = W * H + y * W + 2 * x;
                let (u, v) = chroma(y, x);
                self.uv.observe(source[p], u);
                self.uv.observe(source[p + 1], v);
            }
        }
    }
}

#[derive(Default)]
pub struct DisplayQuality {
    last_nv12: Vec<u8>,
    pitch: usize,
    held_errors: GridErrors,
    pub held_frames: usize,
    pub waiting_for_first: usize,
}

impl DisplayQuality {
    fn remember(&mut self, bytes: &[u8], pitch: usize) {
        self.last_nv12.clear();
        self.last_nv12.extend_from_slice(bytes);
        self.pitch = pitch;
    }
    pub fn hold(&mut self, index: usize, source: &[u8]) {
        if self.last_nv12.is_empty() {
            self.waiting_for_first += 1;
            return;
        }
        let (y, uv) = self.last_nv12.split_at(self.pitch * H);
        self.held_errors
            .sample(index, source, y, self.pitch, |row, x| {
                let p = row * self.pitch + 2 * x;
                (uv[p], uv[p + 1])
            });
        self.held_frames += 1;
    }
    pub fn mse_with_delivered(&self, quality: &Quality) -> (f64, f64) {
        let merge =
            |a: &Errors, b: &Errors| (a.squared + b.squared) as f64 / (a.count + b.count) as f64;
        (
            merge(&self.held_errors.y, &quality.errors.y),
            merge(&self.held_errors.uv, &quality.errors.uv),
        )
    }
}

pub struct Quality {
    pub check_badge: bool,
    pub correct_overlays: usize,
    errors: GridErrors,
    pub display: Option<DisplayQuality>,
    correct_glyphs: [bool; FRAMES.div_ceil(5)],
    glyph_mismatches: usize,
    #[cfg(all(target_os = "macos", feature = "videotoolbox"))]
    pub native_callbacks: usize,
}

impl Default for Quality {
    fn default() -> Self {
        Self {
            check_badge: false,
            correct_overlays: 0,
            errors: GridErrors::default(),
            display: None,
            correct_glyphs: [false; FRAMES.div_ceil(5)],
            glyph_mismatches: 0,
            #[cfg(all(target_os = "macos", feature = "videotoolbox"))]
            native_callbacks: 0,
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
        self.errors.y.count += samples(W, H);
        self.errors.uv.count += 2 * samples(W / 2, H / 2);
        self.overlay(index, decoded, W);
        if let Some(display) = &mut self.display {
            display.remember(decoded, W);
        }
        if typing {
            self.glyph(index, decoded, W);
        }
    }

    pub fn h264(&mut self, index: usize, typing: bool, source: &[u8], pic: &DecodedYUV<'_>) {
        assert_eq!(pic.dimensions(), (W, H));
        let (ys, us, vs) = pic.strides();
        self.lossy_grid(index, typing, source, pic.y(), ys, |y, x| {
            (pic.u()[y * us + x], pic.v()[y * vs + x])
        });
    }

    #[cfg(all(target_os = "macos", feature = "videotoolbox"))]
    pub fn native_nv12(
        &mut self,
        index: usize,
        typing: bool,
        source: &[u8],
        pic: &mrd_pipeline_core::DecodedFrame,
    ) {
        assert_eq!((pic.width, pic.height), (W, H));
        self.native_callbacks += 1;
        let mrd_pipeline_core::DecodedFrameData::CpuNv12 { data, pitch } = &pic.data else {
            panic!("NV12 readback required")
        };
        self.score_nv12(index, typing, source, data, *pitch);
    }

    #[cfg(all(target_os = "macos", feature = "videotoolbox"))]
    pub fn score_nv12(
        &mut self,
        index: usize,
        typing: bool,
        source: &[u8],
        data: &[u8],
        pitch: usize,
    ) {
        if let Some(display) = &mut self.display {
            display.remember(data, pitch);
        }
        let (y, uv) = data.split_at(pitch * H);
        self.lossy_grid(index, typing, source, y, pitch, |row, x| {
            let p = row * pitch + x * 2;
            (uv[p], uv[p + 1])
        });
    }

    fn lossy_grid(
        &mut self,
        index: usize,
        typing: bool,
        source: &[u8],
        luma: &[u8],
        stride: usize,
        chroma: impl Fn(usize, usize) -> (u8, u8),
    ) {
        self.errors.sample(index, source, luma, stride, chroma);
        self.overlay(index, luma, stride);
        if typing {
            self.glyph(index, luma, stride);
        }
    }

    fn overlay(&mut self, index: usize, pixels: &[u8], stride: usize) {
        if !self.check_badge {
            return;
        }
        use super::desktop_motion_scenes::{badge, badge_bit};
        let (x, y) = badge(index);
        let correct = (0..4).all(|bit| {
            let sum: usize = [(5, 5), (10, 5), (5, 10), (10, 10)]
                .iter()
                .map(|(dx, dy)| usize::from(pixels[(y + dy) * stride + x + bit * 16 + dx]))
                .sum();
            (sum >= 128 * 4) == badge_bit(index, bit)
        });
        self.correct_overlays += usize::from(correct);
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
        self.errors.y.mse()
    }
    pub fn chroma_mse(&self) -> f64 {
        self.errors.uv.mse()
    }
    pub fn correct_glyphs(&self) -> usize {
        self.correct_glyphs.iter().filter(|&&v| v).count()
    }
    pub fn glyph_mismatches(&self) -> usize {
        self.glyph_mismatches
    }
}
