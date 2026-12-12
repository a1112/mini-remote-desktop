//! Optional evidence from a separate replay. Source time and the last actual decode are distinct.
use super::{
    desktop_motion_scenes::badge,
    desktop_scenes::{FPS, FRAMES, H, W},
    Result,
};
use serde_json::json;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

const WIDTH: usize = 256;
const HEIGHT: usize = 128;
pub struct Preview {
    target: usize,
    dir: PathBuf,
    x: usize,
    y: usize,
    source: Vec<u8>,
    display: Vec<u8>,
    last: Option<usize>,
}
impl Preview {
    pub fn new(target: usize, dir: PathBuf, marker: bool) -> Result<Self> {
        if target >= FRAMES {
            return Err("crop frame outside corpus".into());
        }
        if dir.try_exists()? {
            return Err("crop output directory already exists".into());
        }
        let (x, y) = if marker {
            let (x, y) = badge(target);
            (
                x.saturating_sub(64).min(W - WIDTH),
                y.saturating_sub(48).min(H - HEIGHT),
            )
        } else {
            ((W - WIDTH) / 2, (H - HEIGHT) / 2)
        };
        Ok(Self {
            target,
            dir,
            x,
            y,
            source: Vec::new(),
            display: Vec::new(),
            last: None,
        })
    }
    pub fn source(&mut self, i: usize, nv12: &[u8]) {
        if i != self.target {
            return;
        }
        let uv = &nv12[W * H..];
        Self::crop(
            self.x,
            self.y,
            nv12,
            W,
            |y, x| (uv[y * W + 2 * x], uv[y * W + 2 * x + 1]),
            &mut self.source,
        );
    }
    pub fn decoded(
        &mut self,
        i: usize,
        y: &[u8],
        pitch: usize,
        uv: impl Fn(usize, usize) -> (u8, u8),
    ) {
        if i > self.target {
            return;
        }
        Self::crop(self.x, self.y, y, pitch, uv, &mut self.display);
        self.last = Some(i);
    }
    fn crop(
        x: usize,
        y: usize,
        plane: &[u8],
        pitch: usize,
        uv: impl Fn(usize, usize) -> (u8, u8),
        out: &mut Vec<u8>,
    ) {
        out.clear();
        for row in y..y + HEIGHT {
            for col in x..x + WIDTH {
                let luma = 298 * (i32::from(plane[row * pitch + col]) - 16);
                let (u, v) = uv(row / 2, col / 2);
                let (u, v) = (i32::from(u) - 128, i32::from(v) - 128);
                out.extend(
                    [luma + 409 * v, luma - 100 * u - 208 * v, luma + 516 * u]
                        .map(|n| ((n + 128) >> 8).clamp(0, 255) as u8),
                );
            }
        }
    }
    pub fn write(self, scene: &str, policy: &str, capacity: Option<u32>) -> Result<()> {
        if self.source.len() != WIDTH * HEIGHT * 3 {
            return Err("requested source frame missing".into());
        }
        fs::create_dir(&self.dir)?;
        let image = |path: &Path, bytes: &[u8]| -> std::io::Result<()> {
            let mut file = fs::File::create_new(path)?;
            write!(file, "P6\n{WIDTH} {HEIGHT}\n255\n")?;
            file.write_all(bytes)
        };
        image(&self.dir.join("source.ppm"), &self.source)?;
        if self.last.is_some() {
            image(&self.dir.join("display.ppm"), &self.display)?;
        }
        let pts = |idx: usize| idx * 1_000_000 / FPS;
        let status = match self.last {
            None => "waiting",
            Some(i) if i == self.target => "fresh",
            _ => "held",
        };
        let metadata = json!({"scene":scene,"policy":policy,"link_kbps":capacity,"frame":self.target,"source_pts_us":pts(self.target),
            "display_pts_us":self.last.map(pts),"status":status,"roi":[self.x,self.y,WIDTH,HEIGHT],"pixel_format":"RGB8_BT601_limited"});
        fs::write(
            self.dir.join("preview.json"),
            serde_json::to_vec_pretty(&metadata)?,
        )?;
        Ok(())
    }
}
