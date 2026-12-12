//! Held-out synthetic panning and independently moving surfaces. Source generation
//! uses a larger periodic texture and never calls the encoder's motion estimator.
use super::desktop_scenes::{H, W};

const MAP_W: usize = 2048;
const MAP_H: usize = 1280;
const MOVES: [(i32, i32); 6] = [(-8, 6), (10, -4), (-6, -10), (4, 8), (12, 2), (-10, 4)];
pub const NAMES: [&str; 2] = ["color-pan", "independent-windows"];

pub struct MotionCorpus {
    map: Vec<u8>,
}

pub fn badge(index: usize) -> (usize, usize) {
    (40 + (index * 11) % (W - 160), 28 + (index * 5) % (H - 96))
}
pub fn badge_bit(index: usize, bit: usize) -> bool {
    (index ^ (index >> 3)) & (1 << bit) != 0
}

impl MotionCorpus {
    pub fn new() -> Self {
        let mut map = vec![0; MAP_W * MAP_H * 3 / 2];
        let (y, uv) = map.split_at_mut(MAP_W * MAP_H);
        for row in 0..MAP_H {
            for col in 0..MAP_W {
                let grain = ((col * 13 + row * 17) ^ (col * row / 127) ^ (col / 4 + row / 7)) % 83;
                let street = col % 127 < 5 || (row + col / 7) % 91 < 5;
                let base = if street {
                    154
                } else {
                    43 + ((col / 31) ^ (row / 29)) % 58
                };
                y[row * MAP_W + col] = (base + grain) as u8;
            }
        }
        for row in 0..MAP_H / 2 {
            for col in 0..MAP_W / 2 {
                let p = row * MAP_W + 2 * col;
                uv[p] = (54 + ((col / 6 + row / 9) ^ (row * col / 211)) % 143) as u8;
                uv[p + 1] = (48 + ((row / 7 + col / 11) ^ (col + 3 * row)) % 153) as u8;
            }
        }
        Self { map }
    }

    pub fn draw(&self, scene: &str, index: usize, out: &mut [u8]) {
        let (color, uv) = out.split_at_mut(W * H);
        let (ytex, ctex) = self.map.split_at(MAP_W * MAP_H);
        let quarter = scene == "independent-windows";
        let views = if quarter { 4 } else { 1 };
        for view in 0..views {
            let (w, h) = if quarter { (W / 2, H / 2) } else { (W, H) };
            let (x, y) = (view % 2 * w, view / 2 * h);
            let offsets = if quarter {
                let (dx, dy) = [(6, 8), (-12, 4), (8, -6), (-4, -10)][view];
                (
                    index as i32 * dx + 312 * view as i32,
                    index as i32 * dy + 250 * view as i32,
                )
            } else {
                let mut point = (0, 0);
                for (phase, (dx, dy)) in MOVES.iter().copied().enumerate() {
                    let n = index.saturating_sub(phase * 40).min(40) as i32;
                    point.0 += dx * n;
                    point.1 += dy * n;
                }
                if index >= 117 {
                    point.0 += 490;
                    point.1 -= 316;
                }
                point
            };
            let ox = offsets.0.rem_euclid(MAP_W as i32) as usize;
            let oy = offsets.1.rem_euclid(MAP_H as i32) as usize;
            for row in 0..h {
                let sy = (oy + row) % MAP_H * MAP_W;
                let sx = ox;
                let n = w.min(MAP_W - sx);
                let d = (y + row) * W + x;
                color[d..d + n].copy_from_slice(&ytex[sy + sx..sy + sx + n]);
                color[d + n..d + w].copy_from_slice(&ytex[sy..sy + w - n]);
            }
            for row in 0..h / 2 {
                let sy = (oy / 2 + row) % (MAP_H / 2) * MAP_W;
                let sx = ox / 2 * 2;
                let n = w.min(MAP_W - sx);
                let d = (y / 2 + row) * W + x;
                uv[d..d + n].copy_from_slice(&ctex[sy + sx..sy + sx + n]);
                uv[d + n..d + w].copy_from_slice(&ctex[sy..sy + w - n]);
            }
        }
        let (x, y) = badge(index);
        for bit in 0..4 {
            let value = if badge_bit(index, bit) { 231 } else { 22 };
            for dy in 0..16 {
                let p = (y + dy) * W + x + bit * 16;
                color[p..p + 16].fill(value);
            }
        }
    }
}
