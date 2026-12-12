pub const W: usize = 1920;
pub const H: usize = 1080;
pub const FPS: usize = 30;
pub const FRAMES: usize = 8 * FPS;

// Deterministic text rows on a stationary background. The changing line and
// scroll use the same glyphs and contrast as the static document.
pub const DIGITS: [[u8; 5]; 10] = [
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

// Version 1 preserves the four legacy luma scenes. The mixed scene also carries
// independent chroma edits and abrupt changes between document and full motion.
pub struct DesktopCorpus {
    page: Vec<u8>,
}

impl DesktopCorpus {
    pub fn new() -> Self {
        Self { page: document() }
    }

    pub fn draw(&self, scene: &str, idx: usize, nv12: &mut [u8]) {
        assert_eq!(nv12.len(), W * H * 3 / 2);
        let (luma, uv) = nv12.split_at_mut(W * H);
        if idx == 0 {
            luma.copy_from_slice(&self.page);
            uv.fill(128);
        }
        if scene == "mixed" {
            // Two seconds per phase. Phase 1 changes chroma only on a stationary page.
            match idx / (FPS * 2) % 4 {
                0 => {
                    luma.copy_from_slice(&self.page);
                    uv.fill(128);
                }
                1 => {
                    uv.fill(128);
                    let x = 2 * ((idx * 7) % (W / 2 - 64));
                    for y in 80..144 {
                        for pair in uv[y * W + x..y * W + x + 128].chunks_exact_mut(2) {
                            pair.copy_from_slice(&[58, 202]);
                        }
                    }
                }
                2 => {
                    self.draw("motion", idx, nv12);
                }
                _ => {
                    luma.copy_from_slice(&self.page);
                    uv.fill(128);
                }
            }
            return;
        }
        match scene {
            "typing" if idx.is_multiple_of(5) => glyph(luma, 45 + idx / 5 * 12, 28, idx / 5 % 10),
            "scroll" => {
                let cut = idx * 5 % H * W;
                let split = luma.len() - cut;
                luma[..split].copy_from_slice(&self.page[cut..]);
                luma[split..].copy_from_slice(&self.page[..cut]);
            }
            "motion" => {
                for (y, row) in luma.chunks_exact_mut(W).enumerate() {
                    for (x, pixel) in row.iter_mut().enumerate() {
                        let (u, v) = (x + idx * 7, y + idx * 3);
                        *pixel = 24 + (((u / 3) ^ (v / 2) ^ ((u * v) >> 8)) % 201) as u8;
                    }
                }
            }
            _ => {}
        }
    }
}
