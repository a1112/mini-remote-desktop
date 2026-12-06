//! Independent source for overlapping, moving panes. No codec data enters the fixture.
use super::desktop_motion_scenes::{badge, badge_bit};
use super::desktop_scenes::{H, W};

const ATLAS_W: usize = 2176;
const ATLAS_H: usize = 1280;
pub const NAME: &str = "layered-panes";

pub struct LayeredPanes {
    atlas: Vec<u8>,
}

#[derive(Clone, Copy)]
struct Pane {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
    ox: i32,
    oy: i32,
}

impl LayeredPanes {
    pub fn new() -> Self {
        let mut atlas = vec![0; ATLAS_W * ATLAS_H * 3 / 2];
        let (luma, uv) = atlas.split_at_mut(ATLAS_W * ATLAS_H);
        for y in 0..ATLAS_H {
            for x in 0..ATLAS_W {
                let road = (x + y / 3) % 137 < 6 || (y + 2 * (x / 5)) % 113 < 4;
                let grain = ((x * 11 + y * 29) ^ (x * y / 151) ^ (y / 5 + x / 11)) % 51;
                let base = if road {
                    168
                } else {
                    48 + ((x / 37) ^ (y / 43)) % 78
                };
                luma[y * ATLAS_W + x] = (base + grain) as u8;
            }
        }
        for y in 0..ATLAS_H / 2 {
            for x in 0..ATLAS_W / 2 {
                let i = y * ATLAS_W + 2 * x;
                uv[i] = (64 + ((x / 13 + y / 5) ^ (x * y / 251)) % 122) as u8;
                uv[i + 1] = (57 + ((2 * y / 13 + x / 7) ^ (x + y / 3)) % 137) as u8;
            }
        }
        Self { atlas }
    }
    fn blit(&self, p: Pane, out: &mut [u8]) {
        let ox = p.ox.rem_euclid(ATLAS_W as i32) as usize;
        let oy = p.oy.rem_euclid(ATLAS_H as i32) as usize;
        for (c, src_base, dst_base) in [(1, 0, 0), (2, ATLAS_W * ATLAS_H, W * H)] {
            for row in 0..p.h / c {
                let src = src_base + ((oy / c + row) % (ATLAS_H / c)) * ATLAS_W;
                let first = p.w.min(ATLAS_W - ox);
                let dst = dst_base + (p.y / c + row) * W + p.x;
                out[dst..dst + first].copy_from_slice(&self.atlas[src + ox..src + ox + first]);
                out[dst + first..dst + p.w].copy_from_slice(&self.atlas[src..src + p.w - first]);
            }
        }
    }
    pub fn draw(&self, index: usize, out: &mut [u8]) {
        let t = index as i32;
        self.blit(
            Pane {
                x: 0,
                y: 0,
                w: W,
                h: H,
                ox: 4 * t,
                oy: -2 * t,
            },
            out,
        );
        // A large pane and a smaller floating pane overlap. Edges are off the block grid.
        self.blit(
            Pane {
                x: 146,
                y: 118,
                w: 966,
                h: 698,
                ox: 154 - 6 * t,
                oy: 226 + 4 * t,
            },
            out,
        );
        let x = 812 + 2 * (index % 90).min(90 - index % 90);
        let y = 314 + 2 * (index % 56).min(56 - index % 56);
        self.blit(
            Pane {
                x,
                y,
                w: 674,
                h: 444,
                ox: 42 + 8 * t,
                oy: 572 + 6 * t,
            },
            out,
        );
        let (x, y) = badge(index);
        for bit in 0..4 {
            let value = if badge_bit(index, bit) { 231 } else { 22 };
            for dy in 0..16 {
                let p = (y + dy) * W + x + bit * 16;
                out[p..p + 16].fill(value);
            }
        }
    }
}
