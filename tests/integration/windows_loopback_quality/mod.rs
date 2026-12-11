use std::{
    collections::{hash_map::DefaultHasher, HashSet},
    ffi::c_void,
    hash::{Hash, Hasher},
    time::Instant,
};

use anyhow::{anyhow, bail, ensure, Context, Result};
use mrd_decode_nvdec::{NvdecDecodedFrame, NvdecDecodedFrameData};
use mrd_pipeline_core::CapturedFrame;
use mrd_render_d3d11::D3d11Renderer;
use serde_json::{json, Value};
use windows::{
    core::Interface,
    Win32::{
        Foundation::HANDLE,
        Graphics::{
            Direct3D11::{
                ID3D11Device, ID3D11DeviceContext, ID3D11Resource, ID3D11Texture2D,
                D3D11_CPU_ACCESS_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ,
                D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
            },
            Dxgi::Common::{
                DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R16_UNORM,
                DXGI_FORMAT_R8_UNORM,
            },
        },
    },
};

use super::describe;

const BLOCK: usize = 8;
const GRID: usize = 16;

pub(super) fn should_sample(frame: usize, every: usize, frames: usize) -> bool {
    let group = frame / every;
    let length = every.min(frames - group * every);
    // The base-2 van der Corput sequence visits early, middle and late phases
    // of successive groups. A sampling interval equal to the GOP must not
    // measure only keyframes. The final partial group still gets one sample.
    let phase = u64::from((group as u32).reverse_bits());
    let offset = (phase * length as u64) >> 32;
    frame % every == offset as usize
}

#[derive(Clone, Copy)]
enum Depth {
    Eight,
    Ten,
}

impl Depth {
    fn scale(self) -> u32 {
        match self {
            Self::Eight => 1,
            Self::Ten => 4,
        }
    }

    fn bytes(self) -> usize {
        match self {
            Self::Eight => 1,
            Self::Ten => 2,
        }
    }

    fn read(self, row: &[u8], x: usize) -> u16 {
        match self {
            Self::Eight => u16::from(row[x]),
            Self::Ten => u16::from_le_bytes([row[2 * x], row[2 * x + 1]]) >> 6,
        }
    }
}

// Fixed reference for NVENC's built-in packed RGB conversion. FFmpeg upstream's
// H.264/HEVC measurements: https://ffmpeg.org/pipermail/ffmpeg-cvslog/2022-August/133327.html
fn limited_luma(bgra: &[u8], depth: Depth) -> u16 {
    let rgb_luma = 299 * u32::from(bgra[2]) + 587 * u32::from(bgra[1]) + 114 * u32::from(bgra[0]);
    (16 * depth.scale() + (219 * depth.scale() * rgb_luma + 127_500) / 255_000) as u16
}

#[derive(Default)]
struct Moments {
    count: u64,
    x: u64,
    y: u64,
    xx: u64,
    yy: u64,
    xy: u64,
}

impl Moments {
    fn add(&mut self, expected: u16, actual: u16) {
        let (x, y) = (u64::from(expected), u64::from(actual));
        self.count += 1;
        self.x += x;
        self.y += y;
        self.xx += x * x;
        self.yy += y * y;
        self.xy += x * y;
    }

    fn ssim(&self, peak: f64) -> f64 {
        let n = self.count as f64;
        let (x, y) = (self.x as f64 / n, self.y as f64 / n);
        let c1 = (0.01 * peak).powi(2);
        let c2 = (0.03 * peak).powi(2);
        let covariance = self.xy as f64 / n - x * y;
        let variance_sum = (self.xx + self.yy) as f64 / n - x * x - y * y;
        (((2.0 * x * y + c1) * (2.0 * covariance + c2))
            / ((x * x + y * y + c1) * (variance_sum + c2)))
            .clamp(-1.0, 1.0)
    }
}

#[derive(Default)]
struct Endpoint {
    count: u64,
    sum: u64,
}

impl Endpoint {
    fn observe(&mut self, code: u16) {
        self.count += 1;
        self.sum += u64::from(code);
    }

    fn mean_8bit_code(&self, depth: Depth) -> Option<f64> {
        (self.count > 0).then(|| self.sum as f64 / self.count as f64 / f64::from(depth.scale()))
    }
}

struct FrameQuality {
    pixels: u64,
    psnr_db: f64,
    ssim: f64,
    mse_8bit_codes: f64,
    source_stddev_8bit_codes: f64,
    source_hash: u64,
    black: Endpoint,
    white: Endpoint,
}

fn measure<'src, 'dst>(
    width: usize,
    height: usize,
    depth: Depth,
    source_row: impl Fn(usize) -> &'src [u8],
    decoded_row: impl Fn(usize) -> &'dst [u8],
) -> Result<FrameQuality> {
    ensure!(width > 0 && height > 0, "empty quality image");
    let source_bytes = width.checked_mul(4).context("source row overflow")?;
    let decoded_bytes = width
        .checked_mul(depth.bytes())
        .context("decoded row overflow")?;
    let peak = match depth {
        Depth::Eight => 255.0,
        Depth::Ten => 1023.0,
    };
    let mut fingerprint = DefaultHasher::new();
    (width, height).hash(&mut fingerprint);
    let mut pixels = 0;
    let mut squared_error = 0;
    let mut weighted_ssim = 0.0;
    let mut source_sum = 0;
    let mut source_square_sum = 0;
    let mut black = Endpoint::default();
    let mut white = Endpoint::default();
    let mut moments: Vec<_> = (0..width.div_ceil(GRID))
        .map(|_| Moments::default())
        .collect();
    for top in (0..height).step_by(GRID) {
        for y in top..(top + BLOCK).min(height) {
            let src = source_row(y);
            let dst = decoded_row(y);
            ensure!(
                src.len() >= source_bytes && dst.len() >= decoded_bytes,
                "mapped row shorter than active picture width {width}"
            );
            for (left, window) in (0..width).step_by(GRID).zip(&mut moments) {
                for x in left..(left + BLOCK).min(width) {
                    let bgra = &src[4 * x..][..4];
                    let reference = limited_luma(bgra, depth);
                    let decoded = depth.read(dst, x);
                    fingerprint.write_u16(reference);
                    window.add(reference, decoded);
                    if bgra[..3] == [0, 0, 0] {
                        black.observe(decoded);
                    } else if bgra[..3] == [255, 255, 255] {
                        white.observe(decoded);
                    }
                }
            }
        }
        for window in &mut moments {
            pixels += window.count;
            squared_error += window.xx + window.yy - 2 * window.xy;
            weighted_ssim += window.ssim(peak) * window.count as f64;
            source_sum += window.x;
            source_square_sum += window.xx;
            *window = Moments::default();
        }
    }
    let n = pixels as f64;
    let scale = f64::from(depth.scale());
    let mse = squared_error as f64 / n;
    let psnr_db = if squared_error == 0 {
        100.0
    } else {
        (10.0 * (peak * peak / mse).log10()).min(100.0)
    };
    Ok(FrameQuality {
        pixels,
        psnr_db,
        ssim: weighted_ssim / n,
        mse_8bit_codes: mse / (scale * scale),
        source_stddev_8bit_codes: (source_square_sum as f64 / n - (source_sum as f64 / n).powi(2))
            .max(0.0)
            .sqrt()
            / scale,
        source_hash: fingerprint.finish(),
        black,
        white,
    })
}

struct StagingPlane {
    desc: D3D11_TEXTURE2D_DESC,
    resource: ID3D11Resource,
}

impl StagingPlane {
    fn enqueue_copy<'a>(
        slot: &'a mut Option<Self>,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        handle: isize,
        format: DXGI_FORMAT,
        width: usize,
        height: usize,
    ) -> Result<&'a ID3D11Resource> {
        ensure!(handle != 0, "null shared texture handle");
        let mut source: Option<ID3D11Texture2D> = None;
        unsafe { device.OpenSharedResource(HANDLE(handle as *mut c_void), &mut source) }
            .context("open shared texture for quality sampling")?;
        let source = source.context("missing shared texture")?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { source.GetDesc(&mut desc) };
        ensure!(
            desc.Width as usize >= width
                && desc.Height as usize >= height
                && desc.Format == format
                && desc.MipLevels == 1
                && desc.ArraySize == 1
                && desc.SampleDesc.Count == 1,
            "unexpected quality texture layout {:?}, expected {width}x{height} {format:?}",
            desc
        );
        if slot.as_ref().is_none_or(|old| {
            old.desc.Width != desc.Width
                || old.desc.Height != desc.Height
                || old.desc.Format != desc.Format
        }) {
            desc.Usage = D3D11_USAGE_STAGING;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            desc.BindFlags = 0;
            desc.MiscFlags = 0;
            let mut texture: Option<ID3D11Texture2D> = None;
            unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture)) }
                .context("create staging texture for quality sampling")?;
            *slot = Some(Self {
                desc,
                resource: texture.context("missing staging texture")?.cast()?,
            });
        }
        let staging = &slot.as_ref().expect("initialized staging plane").resource;
        let source: ID3D11Resource = source.cast()?;
        unsafe { context.CopyResource(staging, &source) };
        Ok(staging)
    }
}

struct MappedPlane<'a> {
    context: &'a ID3D11DeviceContext,
    resource: &'a ID3D11Resource,
    mapped: D3D11_MAPPED_SUBRESOURCE,
    row_bytes: usize,
    height: usize,
}

impl<'a> MappedPlane<'a> {
    fn new(
        context: &'a ID3D11DeviceContext,
        resource: &'a ID3D11Resource,
        row_bytes: usize,
        height: usize,
    ) -> Result<Self> {
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe { context.Map(resource, 0, D3D11_MAP_READ, 0, Some(&mut mapped)) }
            .context("map quality staging texture")?;
        let plane = Self {
            context,
            resource,
            mapped,
            row_bytes,
            height,
        };
        let pitch = plane.mapped.RowPitch as usize;
        ensure!(
            !plane.mapped.pData.is_null()
                && pitch >= row_bytes
                && height > 0
                && pitch
                    .checked_mul(height)
                    .is_some_and(|size| size <= isize::MAX as usize),
            "invalid quality staging row layout"
        );
        Ok(plane)
    }

    fn row(&self, y: usize) -> &[u8] {
        assert!(y < self.height);
        // Map validated the pointer and pitch, the original texture desc covers
        // the active rectangle, and Drop unmaps only after this borrow expires.
        unsafe {
            std::slice::from_raw_parts(
                self.mapped
                    .pData
                    .cast::<u8>()
                    .add(y * self.mapped.RowPitch as usize),
                self.row_bytes,
            )
        }
    }
}

impl Drop for MappedPlane<'_> {
    fn drop(&mut self) {
        unsafe { self.context.Unmap(self.resource, 0) };
    }
}

struct Sample {
    frame_id: usize,
    is_keyframe: bool,
    depth: Depth,
    quality: FrameQuality,
    readback_ms: f64,
    sampling_ms: f64,
}

pub(super) struct QualitySampler {
    every: usize,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    source_staging: Option<StagingPlane>,
    decoded_staging: Option<StagingPlane>,
    samples: Vec<Sample>,
}

impl QualitySampler {
    pub(super) fn new(renderer: &D3d11Renderer, every: usize) -> Result<Self> {
        ensure!(every > 0, "quality sample interval must be positive");
        let raw = renderer.device_ptr();
        let device = unsafe { ID3D11Device::from_raw_borrowed(&raw) }
            .ok_or_else(|| anyhow!("missing renderer device for quality sampling"))?
            .clone();
        let context = unsafe { device.GetImmediateContext() }?;
        Ok(Self {
            every,
            device,
            context,
            source_staging: None,
            decoded_staging: None,
            samples: Vec::new(),
        })
    }

    pub(super) fn sample(
        &mut self,
        frame_id: usize,
        is_keyframe: bool,
        source: &CapturedFrame,
        decoded: &NvdecDecodedFrame,
    ) -> Result<()> {
        let start = Instant::now();
        let src = source
            .d3d11_shared_bgra()
            .context("expected shared BGRA quality reference")?;
        let (handle, depth, format) = match &decoded.data {
            NvdecDecodedFrameData::D3D11SharedNv12 {
                shared_handle_y, ..
            } => (*shared_handle_y, Depth::Eight, DXGI_FORMAT_R8_UNORM),
            NvdecDecodedFrameData::D3D11SharedP010 {
                shared_handle_y, ..
            } => (*shared_handle_y, Depth::Ten, DXGI_FORMAT_R16_UNORM),
            _ => bail!("expected shared NV12/P010 for quality sampling"),
        };
        let (width, height) = (decoded.width, decoded.height);
        ensure!(
            (src.width as usize, src.height as usize) == (width, height),
            "quality source and decoded active sizes differ"
        );
        let source_bytes = width.checked_mul(4).context("source row overflow")?;
        let decoded_bytes = width
            .checked_mul(depth.bytes())
            .context("decoded row overflow")?;
        let source_staging = StagingPlane::enqueue_copy(
            &mut self.source_staging,
            &self.device,
            &self.context,
            src.shared_handle,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            width,
            height,
        )?;
        let decoded_staging = StagingPlane::enqueue_copy(
            &mut self.decoded_staging,
            &self.device,
            &self.context,
            handle,
            format,
            width,
            height,
        )?;
        let src_map = MappedPlane::new(&self.context, source_staging, source_bytes, height)?;
        let dst_map = MappedPlane::new(&self.context, decoded_staging, decoded_bytes, height)?;
        let readback_ms = start.elapsed().as_secs_f64() * 1000.0;
        let quality = measure(width, height, depth, |y| src_map.row(y), |y| dst_map.row(y))?;
        drop((dst_map, src_map));
        self.samples.push(Sample {
            frame_id,
            is_keyframe,
            depth,
            quality,
            readback_ms,
            sampling_ms: start.elapsed().as_secs_f64() * 1000.0,
        });
        Ok(())
    }

    pub(super) fn report(&self) -> Value {
        let stats =
            |get: fn(&Sample) -> f64| describe(&self.samples.iter().map(get).collect::<Vec<_>>());
        let psnr = stats(|s| s.quality.psnr_db);
        let ssim = stats(|s| s.quality.ssim);
        // Pool squared errors in linear units. Averaging dB would over-weight
        // exact frames when assessing the complete capture.
        let sampled_pixels: u64 = self.samples.iter().map(|s| s.quality.pixels).sum();
        let normalized_sse: f64 = self
            .samples
            .iter()
            .map(|s| {
                let peak_8bit_codes: f64 = match s.depth {
                    Depth::Eight => 255.0,
                    Depth::Ten => 1023.0 / 4.0,
                };
                s.quality.mse_8bit_codes * s.quality.pixels as f64 / peak_8bit_codes.powi(2)
            })
            .sum();
        let pooled_psnr = (sampled_pixels > 0).then(|| {
            if normalized_sse == 0.0 {
                100.0
            } else {
                (10.0 * (sampled_pixels as f64 / normalized_sse).log10()).min(100.0)
            }
        });
        let distinct = self
            .samples
            .iter()
            .map(|s| s.quality.source_hash)
            .collect::<HashSet<_>>()
            .len();
        let frames: Vec<_> = self
            .samples
            .iter()
            .map(|s| {
                json!({
                    "frame_id": s.frame_id,
                    "is_keyframe": s.is_keyframe,
                    "pixels": s.quality.pixels,
                    "y_psnr_db": s.quality.psnr_db,
                    "y_ssim": s.quality.ssim,
                    "source_stddev_8bit_codes": s.quality.source_stddev_8bit_codes,
                    "black_rgb_pixels": s.quality.black.count,
                    "black_decoded_mean_8bit_code": s.quality.black.mean_8bit_code(s.depth),
                    "white_rgb_pixels": s.quality.white.count,
                    "white_decoded_mean_8bit_code": s.quality.white.mean_8bit_code(s.depth),
                })
            })
            .collect();
        json!({
            "sample_every": self.every, "sample_count": self.samples.len(),
            "temporal_sampling": "one sample per group, with a deterministic staggered offset",
            "keyframe_samples": self.samples.iter().filter(|s| s.is_keyframe).count(),
            "source_sample_count": self.samples.len(), "decoded_sample_count": self.samples.len(),
            "distinct_sampled_source_luma_images": distinct,
            "reference": "full-range BGRA converted to limited-range BT.601 Y in native 8/10-bit codes",
            "spatial_sampling": "contiguous 8x8 blocks at 16-pixel intervals in x and y, starting at the top left, clipped to active dimensions",
            "metric": "luma only; native-code PSNR (peak 255/1023, capped at 100 dB); local uniform-window population SSIM, K1=0.01 K2=0.03, pixel-weighted block mean",
            "psnr_db_p50": psnr["p50"], "ssim_p50": ssim["p50"], "psnr_db": psnr, "ssim": ssim,
            "pooled_psnr_db": pooled_psnr,
            "mse_8bit_codes": stats(|s| s.quality.mse_8bit_codes),
            "readback_ms": stats(|s| s.readback_ms),
            "post_present_sampling_ms": stats(|s| s.sampling_ms),
            "frames": frames,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sampling_covers_gop_phases_and_the_final_partial_group() {
        let samples: Vec<_> = (0..305).filter(|&id| should_sample(id, 30, 305)).collect();
        assert_eq!(samples.len(), 11);
        assert_eq!(&samples[..4], &[0, 45, 67, 112]);
        assert!(samples.last().unwrap() >= &300);
        assert!((0..12).all(|id| should_sample(id, 1, 12)));
    }

    #[test]
    #[ignore = "requires NVIDIA H.264 encode and decode"]
    fn nvenc_rgb_reference_matches_decoded_color_bars() -> Result<()> {
        use mrd_decode_nvdec::{NvdecCodecKind, NvdecDecoder, NvdecOutputMode};
        use mrd_encode_nvenc::NvencH264Encoder;
        use mrd_pipeline_core::{FramePixelFormat, VideoEncoder};

        let bars = [
            [0, 0, 0, 255],
            [255, 255, 255, 255],
            [0, 0, 255, 255],
            [0, 255, 0, 255],
            [255, 0, 0, 255],
            [128, 128, 128, 255],
        ];
        let (width, height) = (64 * bars.len(), 128);
        let row: Vec<u8> = (0..width).flat_map(|x| bars[x / 64]).collect();
        let input = CapturedFrame::from_cpu(
            width,
            height,
            FramePixelFormat::Bgra32,
            1,
            row.repeat(height),
        );
        let mut encoder =
            NvencH264Encoder::new_max_speed_with_bitrate(width, height, 60, 20_000_000)?;
        let mut decoder = NvdecDecoder::new_for_codec_with_output_mode(
            NvdecCodecKind::H264,
            NvdecOutputMode::CpuNv12,
        )
        .map_err(|e| anyhow!(e))?;
        for unit in encoder.encode(&input)? {
            decoder
                .push_access_unit(&unit.bytes)
                .map_err(|e| anyhow!(e))?;
        }
        let output = decoder
            .drain_decoded_frames()
            .pop()
            .context("missing color bar output")?;
        let (pixels, pitch) = output.cpu_nv12().context("missing decoded NV12 luma")?;
        let mut measured = Vec::new();
        for (i, bar) in bars.iter().enumerate() {
            // Average the central 32x32 region, away from the compressed edges.
            let mut sum = 0u64;
            for y in height / 2 - 16..height / 2 + 16 {
                sum += pixels[y * pitch + i * 64 + 16..y * pitch + i * 64 + 48]
                    .iter()
                    .map(|&v| u64::from(v))
                    .sum::<u64>();
            }
            measured.push(sum as f64 / 1024.0);
            let expected = f64::from(limited_luma(bar, Depth::Eight));
            ensure!(
                (measured[i] - expected).abs() <= 2.0,
                "NVENC BGRA reference mismatch for {bar:?}: decoded {}, expected {expected}",
                measured[i]
            );
        }
        println!(
            "NVENC H.264 decoded Y for black, white, red, green, blue, grey128 = {measured:?}"
        );
        Ok(())
    }

    #[test]
    fn nvenc_bgra_reference_uses_limited_range_and_preserves_channel_order() {
        let reference = |b, g, r| limited_luma(&[b, g, r, 255], Depth::Eight);
        assert_eq!(reference(0, 0, 0), 16);
        assert_eq!(reference(255, 255, 255), 235);
        assert_eq!(reference(0, 0, 255), 81);
        assert_eq!(reference(0, 255, 0), 145);
        assert_eq!(reference(255, 0, 0), 41);
    }

    #[test]
    fn p010_reads_left_aligned_words_and_scores_in_native_precision() {
        let bgra = [0; 4];
        assert_eq!(limited_luma(&bgra, Depth::Ten), 64);
        assert_eq!(limited_luma(&[255; 4], Depth::Ten), 940);
        let y = ((65u16 << 6) | 63).to_le_bytes();
        let stats = measure(1, 1, Depth::Ten, |_| &bgra, |_| &y).unwrap();
        assert_eq!(stats.pixels, 1);
        assert_eq!(stats.mse_8bit_codes, 1.0 / 16.0);
        assert!((stats.psnr_db - 20.0 * 1023.0_f64.log10()).abs() < 1.0e-10);
    }

    #[test]
    fn identical_odd_sized_frame_scores_perfectly_and_skips_row_padding() {
        let (width, height) = (19usize, 17usize);
        let mut source = vec![0xff; (width * 4 + 7) * height];
        let mut decoded = vec![0xee; (width + 5) * height];
        for row in 0..height {
            for x in 0..width {
                let index = (width * 4 + 7) * row + x * 4;
                source[index..index + 4].fill((x * 7 + row) as u8);
                decoded[(width + 5) * row + x] =
                    limited_luma(&source[index..index + 4], Depth::Eight) as u8;
            }
        }
        let score = measure(
            width,
            height,
            Depth::Eight,
            |row| &source[row * (width * 4 + 7)..][..width * 4],
            |row| &decoded[row * (width + 5)..][..width],
        )
        .unwrap();
        assert_eq!(score.pixels, (8 + 3) * (8 + 1));
        assert_eq!(
            (score.psnr_db, score.ssim, score.mse_8bit_codes),
            (100.0, 1.0, 0.0)
        );
        assert!(measure(
            width,
            height,
            Depth::Eight,
            |_| &source[..7],
            |_| &decoded[..width]
        )
        .is_err());
        assert!(measure(0, height, Depth::Eight, |_| &[], |_| &[]).is_err());
    }

    #[test]
    fn ssim_uses_spatial_windows_and_observes_local_damage() {
        let width = 24;
        let mut source = vec![0u8; width * 4];
        source[16 * 4..].fill(255);
        let decoded = vec![16u8; width];
        let score = measure(width, 8, Depth::Eight, |_| &source, |_| &decoded).unwrap();
        let c1 = (0.01 * 255.0_f64).powi(2);
        let damaged_window =
            (2.0 * 16.0 * 235.0 + c1) / (16.0_f64.powi(2) + 235.0_f64.powi(2) + c1);
        assert_eq!(score.mse_8bit_codes, 219.0_f64.powi(2) / 2.0);
        assert!((score.ssim - (1.0 + damaged_window) / 2.0).abs() < 1.0e-12);
        assert_eq!((score.black.count, score.white.count), (64, 64));
    }
}
