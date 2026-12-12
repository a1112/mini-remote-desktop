mod desktop_refresh;

use desktop_refresh::DesktopRefresh;
use mrd_pipeline_core::{
    i420_len, write_i420, CapturedFrame, EncodedAccessUnit, FramePixelFormat, PipelineError,
    VideoCodec, VideoEncoder,
};
use openh264::{
    encoder::{
        BitRate, Complexity, Encoder, EncoderConfig, FrameRate, IntraFramePeriod, RateControlMode,
        UsageType,
    },
    formats::YUVSlices,
    OpenH264API,
};

pub struct OpenH264Encoder {
    encoder: Encoder,
    width: usize,
    height: usize,
    fps: u32,
    frame_index: u64,
    last_forced_intra_timestamp_us: Option<u64>,
    desktop_refresh: Option<DesktopRefresh>,
    i420: Vec<u8>,
    max_access_unit_bytes: Option<usize>,
    rejected_access_unit: bool,
}

const RECOVERY_KEYFRAME_INTERVAL_US: u64 = 1_000_000;
const ACCESS_UNIT_PARAMETER_SET_HEADROOM_BYTES: usize = 4 * 1024;
const OPENH264_MAX_NATIVE_FRAME_RATE: u32 = 60;
const OPENH264_IDR_BITRATE_RATIO: u64 = 4;

fn bounded_bitrate(bitrate: u32, fps: u32, max_bytes: usize) -> Result<u32, PipelineError> {
    if bitrate == 0 || fps == 0 {
        return Err(PipelineError::message(
            "openh264 budget rate must be non-zero",
        ));
    }
    let payload_bytes = max_bytes
        .checked_sub(ACCESS_UNIT_PARAMETER_SET_HEADROOM_BYTES)
        .filter(|bytes| *bytes > 0)
        .ok_or_else(|| PipelineError::message("openh264 access unit budget too small"))?;
    let payload_bits = payload_bytes
        .checked_mul(8)
        .and_then(|bits| u32::try_from(bits).ok())
        .ok_or_else(|| PipelineError::message("openh264 access unit bit budget overflow"))?;
    // Locked OpenH264 allocates four average frames to an IDR, including the
    // first IDR. Its native frame-rate ceiling is 60 even for higher requests.
    let budget_bitrate = u64::from(payload_bits)
        .checked_mul(u64::from(fps.min(OPENH264_MAX_NATIVE_FRAME_RATE)))
        .ok_or_else(|| PipelineError::message("openh264 budget bitrate overflow"))?
        / OPENH264_IDR_BITRATE_RATIO;
    Ok(u64::from(bitrate).min(budget_bitrate) as u32)
}

fn check_bounded_access_unit_size(
    byte_len: usize,
    max_bytes: Option<usize>,
) -> Result<(), PipelineError> {
    if max_bytes.is_some_and(|limit| byte_len > limit) {
        Err(PipelineError::message(
            "openh264 encoded access unit exceeds budget",
        ))
    } else {
        Ok(())
    }
}

impl OpenH264Encoder {
    pub fn new(width: usize, height: usize, fps: u32) -> Result<Self, PipelineError> {
        Self::new_internal(width, height, fps, None, None, None)
    }

    pub fn new_with_bitrate(
        width: usize,
        height: usize,
        fps: u32,
        bitrate: u32,
    ) -> Result<Self, PipelineError> {
        Self::new_internal(width, height, fps, Some(bitrate.max(1)), None, None)
    }

    /// Rate-controlled desktop video. At up to 30 fps, inexpensive predictive
    /// frames can extend the interval between periodic IDRs.
    pub fn new_for_desktop(
        width: usize,
        height: usize,
        fps: u32,
        bitrate: u32,
    ) -> Result<Self, PipelineError> {
        let refresh = (1..=30)
            .contains(&fps)
            .then(|| DesktopRefresh::new(fps, bitrate));
        Self::new_internal(width, height, fps, Some(bitrate.max(1)), None, refresh)
    }

    /// Applies an IDR-aware bitrate target for a bounded complete access unit.
    ///
    /// The requested dimensions and frame rate are retained. The effective
    /// bitrate cannot exceed `bitrate`; the budget accounts for OpenH264's
    /// native 60-fps ceiling and four-frame IDR target. This is a rate-control
    /// target, not a guaranteed encoded-size ceiling for arbitrary pictures.
    /// A larger normalized AU returns an error and stops further publication
    /// from this encoder, so dependent P frames cannot reference a withheld AU.
    pub fn new_with_bitrate_and_access_unit_limit(
        width: usize,
        height: usize,
        fps: u32,
        bitrate: u32,
        max_access_unit_bytes: usize,
    ) -> Result<Self, PipelineError> {
        let bitrate = bounded_bitrate(bitrate, fps, max_access_unit_bytes)?;
        Self::new_internal(
            width,
            height,
            fps,
            Some(bitrate),
            Some(max_access_unit_bytes),
            None,
        )
    }

    fn new_internal(
        width: usize,
        height: usize,
        fps: u32,
        bitrate: Option<u32>,
        max_access_unit_bytes: Option<usize>,
        desktop_refresh: Option<DesktopRefresh>,
    ) -> Result<Self, PipelineError> {
        validate_even_dimensions(width, height)?;

        let rate_control_mode = if bitrate.is_some() {
            RateControlMode::Bitrate
        } else {
            RateControlMode::Off
        };

        let max_refresh_frames = desktop_refresh
            .as_ref()
            .map_or(fps.max(1), DesktopRefresh::max_frames);
        let mut config = EncoderConfig::new()
            .usage_type(openh264_usage_type())
            .max_frame_rate(FrameRate::from_hz(fps.max(1) as f32))
            .intra_frame_period(IntraFramePeriod::from_num_frames(max_refresh_frames))
            .rate_control_mode(rate_control_mode)
            .complexity(Complexity::Low)
            .num_threads(openh264_thread_count())
            .max_slice_len(openh264_max_slice_len())
            .scene_change_detect(openh264_scene_change_detection())
            .adaptive_quantization(false)
            .background_detection(false)
            .skip_frames(bitrate.is_some());

        if let Some(bitrate) = bitrate {
            config = config.bitrate(BitRate::from_bps(bitrate));
        }

        let api = OpenH264API::from_source();
        let encoder = Encoder::with_api_config(api, config).map_err(|error| {
            PipelineError::message(format!("create openh264 encoder failed: {error}"))
        })?;

        Ok(Self {
            encoder,
            width,
            height,
            fps: fps.max(1),
            frame_index: 0,
            last_forced_intra_timestamp_us: None,
            desktop_refresh,
            i420: vec![0; i420_len(width, height)?],
            max_access_unit_bytes,
            rejected_access_unit: false,
        })
    }

    pub fn new_speed(width: usize, height: usize, fps: u32) -> Result<Self, PipelineError> {
        Self::new(width, height, fps)
    }
}

#[cfg(test)]
mod access_unit_budget_tests {
    use super::*;

    const LIMIT: usize = 128 * 1024;

    #[test]
    fn hd30_budget_covers_first_and_periodic_idr_targets() {
        assert_eq!(bounded_bitrate(10_000_000, 30, LIMIT).unwrap(), 7_618_560);
    }

    #[test]
    fn software_budget_uses_native_sixty_fps_ceiling() {
        assert_eq!(bounded_bitrate(20_000_000, 60, LIMIT).unwrap(), 15_237_120);
        assert_eq!(bounded_bitrate(40_000_000, 120, LIMIT).unwrap(), 15_237_120);
    }

    #[test]
    fn budget_does_not_increase_approved_bitrate() {
        assert_eq!(bounded_bitrate(2_000_000, 30, LIMIT).unwrap(), 2_000_000);
    }

    #[test]
    fn budget_rejects_zero_fps() {
        assert!(bounded_bitrate(10_000_000, 0, LIMIT).is_err());
    }

    #[test]
    fn budget_rejects_zero_bitrate() {
        assert!(bounded_bitrate(0, 30, LIMIT).is_err());
    }

    #[test]
    fn budget_rejects_limits_without_parameter_set_headroom() {
        for limit in [0, 1, 4_095, 4_096] {
            assert!(bounded_bitrate(10_000_000, 30, limit).is_err());
        }
    }

    #[test]
    fn budget_rejects_bit_count_overflow() {
        assert!(bounded_bitrate(10_000_000, 30, usize::MAX).is_err());
        let too_many_bits = (u32::MAX as usize / 8) + 4_097;
        assert!(bounded_bitrate(10_000_000, 30, too_many_bits).is_err());
    }

    #[test]
    fn complete_normalized_access_unit_includes_all_slice_bytes() {
        assert!(check_bounded_access_unit_size(LIMIT, Some(LIMIT)).is_ok());
        assert!(check_bounded_access_unit_size(LIMIT + 1, Some(LIMIT)).is_err());
        assert!(check_bounded_access_unit_size(LIMIT + 1, None).is_ok());
    }
}

impl VideoEncoder for OpenH264Encoder {
    fn request_keyframe(&mut self) {
        self.encoder.force_intra_frame();
    }

    fn encode(&mut self, frame: &CapturedFrame) -> Result<Vec<EncodedAccessUnit>, PipelineError> {
        if self.rejected_access_unit {
            return Err(PipelineError::message(
                "openh264 access unit budget already rejected",
            ));
        }
        validate_even_dimensions(frame.width, frame.height)?;

        if frame.width != self.width || frame.height != self.height {
            return Err(PipelineError::message(format!(
                "frame size mismatch: expected {}x{}, got {}x{}",
                self.width, self.height, frame.width, frame.height
            )));
        }

        let force_intra = self.should_force_intra(frame.timestamp_us);
        if force_intra {
            self.encoder.force_intra_frame();
        }

        write_i420(frame, &mut self.i420)?;
        let y_size = frame.width * frame.height;
        let uv_size = y_size / 4;
        let yuv = YUVSlices::new(
            (
                &self.i420[..y_size],
                &self.i420[y_size..y_size + uv_size],
                &self.i420[y_size + uv_size..],
            ),
            (frame.width, frame.height),
            (frame.width, frame.width / 2, frame.width / 2),
        );
        let bitstream = self
            .encoder
            .encode(&yuv)
            .map_err(|error| PipelineError::message(format!("openh264 encode failed: {error}")))?;

        let bytes = normalize_h264_bitstream(bitstream.to_vec());
        if let Err(error) = check_bounded_access_unit_size(bytes.len(), self.max_access_unit_bytes)
        {
            self.rejected_access_unit = true;
            return Err(error);
        }
        let units = encoded_access_units_from_bytes(VideoCodec::H264, frame.timestamp_us, bytes);
        if let Some(refresh) = &mut self.desktop_refresh {
            refresh.record(self.frame_index, frame.timestamp_us, units.first());
        }
        self.frame_index += 1;
        Ok(units)
    }
}

impl OpenH264Encoder {
    fn should_force_intra(&mut self, timestamp_us: u64) -> bool {
        if let Some(refresh) = &self.desktop_refresh {
            return refresh.keyframe_due(self.frame_index, timestamp_us);
        }
        let frame_interval_due =
            self.frame_index == 0 || self.frame_index.is_multiple_of(self.fps as u64);
        let recovery_interval_due = self
            .last_forced_intra_timestamp_us
            .is_some_and(|last| timestamp_us.saturating_sub(last) >= RECOVERY_KEYFRAME_INTERVAL_US);

        if frame_interval_due || recovery_interval_due {
            self.last_forced_intra_timestamp_us = Some(timestamp_us);
            true
        } else {
            false
        }
    }
}

fn validate_even_dimensions(width: usize, height: usize) -> Result<(), PipelineError> {
    if width == 0 || height == 0 {
        return Err(PipelineError::message(format!(
            "openh264 frame dimensions must be non-zero, got {width}x{height}"
        )));
    }

    if !width.is_multiple_of(2) || !height.is_multiple_of(2) {
        return Err(PipelineError::message(format!(
            "openh264 requires even frame dimensions, got {width}x{height}"
        )));
    }

    Ok(())
}

fn openh264_thread_count() -> u16 {
    let available = std::thread::available_parallelism()
        .map(std::num::NonZeroUsize::get)
        .unwrap_or(1);
    resolve_openh264_thread_count(available)
}

fn resolve_openh264_thread_count(available: usize) -> u16 {
    available.clamp(1, 12) as u16
}

fn openh264_max_slice_len() -> u32 {
    65_536
}

fn openh264_usage_type() -> UsageType {
    UsageType::CameraVideoRealTime
}

fn openh264_scene_change_detection() -> bool {
    false
}

fn normalize_h264_bitstream(bytes: Vec<u8>) -> Vec<u8> {
    if looks_like_annex_b(&bytes) {
        return bytes;
    }

    if let Some(converted) = avcc_to_annex_b(&bytes) {
        return converted;
    }

    bytes
}

fn encoded_access_units_from_bytes(
    codec: VideoCodec,
    timestamp_us: u64,
    bytes: Vec<u8>,
) -> Vec<EncodedAccessUnit> {
    if bytes.is_empty() {
        return Vec::new();
    }

    vec![EncodedAccessUnit {
        codec,
        timestamp_us,
        is_keyframe: codec == VideoCodec::H264 && annex_b_contains_h264_idr(&bytes),
        bytes,
    }]
}

fn looks_like_annex_b(bytes: &[u8]) -> bool {
    bytes.windows(4).any(|window| window == [0, 0, 0, 1])
        || bytes.windows(3).any(|window| window == [0, 0, 1])
}

fn avcc_to_annex_b(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut offset = 0usize;
    let mut annex_b = Vec::with_capacity(bytes.len() + 16);

    while offset + 4 <= bytes.len() {
        let nal_len = u32::from_be_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ]) as usize;
        offset += 4;

        if nal_len == 0 || offset + nal_len > bytes.len() {
            return None;
        }

        annex_b.extend_from_slice(&[0, 0, 0, 1]);
        annex_b.extend_from_slice(&bytes[offset..offset + nal_len]);
        offset += nal_len;
    }

    if offset == bytes.len() && !annex_b.is_empty() {
        Some(annex_b)
    } else {
        None
    }
}

fn annex_b_contains_h264_idr(access_unit: &[u8]) -> bool {
    let mut offset = 0usize;
    while offset < access_unit.len() {
        let Some((nal_offset, start_code_len)) = find_annex_b_start_code(access_unit, offset)
        else {
            break;
        };
        let nal_header_offset = nal_offset + start_code_len;
        if nal_header_offset >= access_unit.len() {
            break;
        }
        if access_unit[nal_header_offset] & 0x1f == 5 {
            return true;
        }
        offset = nal_header_offset + 1;
    }
    false
}

fn find_annex_b_start_code(bytes: &[u8], from: usize) -> Option<(usize, usize)> {
    let mut index = from;
    while index + 3 <= bytes.len() {
        if bytes[index..].starts_with(&[0, 0, 1]) {
            return Some((index, 3));
        }
        if index + 4 <= bytes.len() && bytes[index..].starts_with(&[0, 0, 0, 1]) {
            return Some((index, 4));
        }
        index += 1;
    }
    None
}

fn clamp_u8(value: i32) -> u8 {
    value.clamp(0, 255) as u8
}

#[allow(dead_code)]
fn to_rgba(frame: &CapturedFrame) -> Result<Vec<u8>, PipelineError> {
    let expected_len = frame
        .width
        .checked_mul(frame.height)
        .and_then(|pixels| match frame.pixel_format {
            FramePixelFormat::Bgra32 | FramePixelFormat::Rgba32 => pixels.checked_mul(4),
            FramePixelFormat::Rgb24 => pixels.checked_mul(3),
            FramePixelFormat::Nv12 => i420_len(frame.width, frame.height).ok(),
        })
        .ok_or_else(|| PipelineError::message("frame buffer size overflow"))?;

    if frame.data.len() != expected_len {
        return Err(PipelineError::message(format!(
            "frame bytes mismatch: expected {expected_len}, got {}",
            frame.data.len()
        )));
    }

    match frame.pixel_format {
        FramePixelFormat::Rgba32 => Ok(frame.data.clone()),
        FramePixelFormat::Bgra32 => {
            // Optimized BGRA→RGBA conversion using swap_words
            // BGRA = [B, G, R, A], RGBA = [R, G, B, A]
            // We need to swap B and R in each 4-byte pixel
            let mut rgba = Vec::with_capacity(frame.data.len());
            for chunk in frame.data.as_chunks::<4>().0 {
                // Swap R and B channels
                rgba.extend_from_slice(&[chunk[2], chunk[1], chunk[0], chunk[3]]);
            }
            Ok(rgba)
        }
        FramePixelFormat::Rgb24 => {
            let mut rgba = Vec::with_capacity(frame.width * frame.height * 4);
            for chunk in frame.data.as_chunks::<3>().0 {
                rgba.extend_from_slice(&[chunk[0], chunk[1], chunk[2], 255]);
            }
            Ok(rgba)
        }
        FramePixelFormat::Nv12 => nv12_to_rgba(frame),
    }
}

fn nv12_to_rgba(frame: &CapturedFrame) -> Result<Vec<u8>, PipelineError> {
    let y_size = frame
        .width
        .checked_mul(frame.height)
        .ok_or_else(|| PipelineError::message("NV12 luma byte size overflow"))?;
    let mut rgba = Vec::with_capacity(frame.width * frame.height * 4);
    for y in 0..frame.height {
        let y_row = y * frame.width;
        let uv_row = y_size + (y / 2) * frame.width;
        for x in 0..frame.width {
            let luma = frame.data[y_row + x] as i32;
            let uv_x = (x / 2) * 2;
            let u = frame.data[uv_row + uv_x] as i32;
            let v = frame.data[uv_row + uv_x + 1] as i32;
            let c = (luma - 16).max(0);
            let d = u - 128;
            let e = v - 128;
            rgba.push(clamp_u8((298 * c + 409 * e + 128) >> 8));
            rgba.push(clamp_u8((298 * c - 100 * d - 208 * e + 128) >> 8));
            rgba.push(clamp_u8((298 * c + 516 * d + 128) >> 8));
            rgba.push(255);
        }
    }
    Ok(rgba)
}

#[cfg(test)]
mod conversion_tests {
    use super::*;

    #[test]
    #[ignore]
    fn perf_openh264_2k_configuration_matrix() {
        struct Variant {
            name: &'static str,
            encoder: Encoder,
            samples_ms: Vec<f64>,
        }

        let width = 2560;
        let height = 1440;
        let definitions = [
            ("single-auto", 0, None),
            ("slice-1200-t4", 4, Some(1_200)),
            ("slice-1200-t8", 8, Some(1_200)),
            ("slice-1200-auto", 0, Some(1_200)),
            ("slice-16k-t4", 4, Some(16_384)),
            ("slice-64k-t4", 4, Some(65_536)),
            ("slice-64k-t8", 8, Some(65_536)),
            ("slice-64k-t12", 12, Some(65_536)),
            ("slice-256k-t8", 8, Some(262_144)),
        ];
        let mut variants = definitions
            .into_iter()
            .map(|(name, threads, max_slice_len)| {
                let mut config = EncoderConfig::new()
                    .usage_type(UsageType::CameraVideoRealTime)
                    .max_frame_rate(FrameRate::from_hz(30.0))
                    .intra_frame_period(IntraFramePeriod::from_num_frames(30))
                    .rate_control_mode(RateControlMode::Off)
                    .complexity(Complexity::Low)
                    .num_threads(threads)
                    .scene_change_detect(false)
                    .adaptive_quantization(false)
                    .background_detection(false)
                    .skip_frames(false);
                if let Some(max_slice_len) = max_slice_len {
                    config = config.max_slice_len(max_slice_len);
                }
                Variant {
                    name,
                    encoder: Encoder::with_api_config(OpenH264API::from_source(), config)
                        .expect("create matrix encoder"),
                    samples_ms: Vec::with_capacity(48),
                }
            })
            .collect::<Vec<_>>();
        let mut frame = CapturedFrame::from_cpu(
            width,
            height,
            FramePixelFormat::Bgra32,
            0,
            vec![0_u8; width * height * 4],
        );
        let mut i420 = vec![0_u8; i420_len(width, height).expect("i420 size")];

        for frame_index in 0..48_usize {
            for pixel in frame.data.as_chunks_mut::<4>().0 {
                pixel.copy_from_slice(&[frame_index as u8, 64, 192, 255]);
            }
            write_i420(&frame, &mut i420).unwrap();
            let y_size = width * height;
            let uv_size = y_size / 4;
            let yuv = YUVSlices::new(
                (
                    &i420[..y_size],
                    &i420[y_size..y_size + uv_size],
                    &i420[y_size + uv_size..],
                ),
                (width, height),
                (width, width / 2, width / 2),
            );
            let start_variant = frame_index % variants.len();
            for offset in 0..variants.len() {
                let variant_index = (start_variant + offset) % variants.len();
                let variant = &mut variants[variant_index];
                if frame_index == 0 || frame_index == 30 {
                    variant.encoder.force_intra_frame();
                }
                let started = std::time::Instant::now();
                let bitstream = variant.encoder.encode(&yuv).expect("matrix encode");
                let _bytes = bitstream.to_vec();
                variant
                    .samples_ms
                    .push(started.elapsed().as_secs_f64() * 1000.0);
            }
        }

        for variant in &mut variants {
            variant.samples_ms.sort_by(f64::total_cmp);
            let p50 = variant.samples_ms[variant.samples_ms.len() / 2];
            let p95 = variant.samples_ms
                [(variant.samples_ms.len() * 95 / 100).min(variant.samples_ms.len() - 1)];
            eprintln!("{} p50={p50:.3}ms p95={p95:.3}ms", variant.name);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        avcc_to_annex_b, encoded_access_units_from_bytes, looks_like_annex_b,
        normalize_h264_bitstream, openh264_max_slice_len, openh264_scene_change_detection,
        openh264_usage_type, resolve_openh264_thread_count,
    };
    use mrd_pipeline_core::VideoCodec;
    use openh264::encoder::UsageType;

    #[test]
    fn avcc_bitstream_is_converted_to_annex_b() {
        let avcc = vec![0, 0, 0, 2, 0x67, 0x42, 0, 0, 0, 3, 0x68, 0xce, 0x06];
        let annex_b = avcc_to_annex_b(&avcc).expect("convert avcc");

        assert_eq!(
            annex_b,
            vec![0, 0, 0, 1, 0x67, 0x42, 0, 0, 0, 1, 0x68, 0xce, 0x06]
        );
        assert!(looks_like_annex_b(&annex_b));
        assert_eq!(normalize_h264_bitstream(avcc), annex_b);
    }

    #[test]
    fn empty_bitstream_produces_no_access_units() {
        let access_units = encoded_access_units_from_bytes(VideoCodec::H264, 123, Vec::new());

        assert!(access_units.is_empty());
    }

    #[test]
    fn desktop_encoder_uses_low_latency_camera_mode() {
        assert!(matches!(
            openh264_usage_type(),
            UsageType::CameraVideoRealTime
        ));
    }

    #[test]
    fn desktop_encoder_caps_slice_workers_for_hybrid_cpus() {
        assert_eq!(resolve_openh264_thread_count(20), 12);
        assert_eq!(resolve_openh264_thread_count(4), 4);
        assert_eq!(resolve_openh264_thread_count(1), 1);
    }

    #[test]
    fn desktop_encoder_uses_parallel_64k_slices() {
        assert_eq!(openh264_max_slice_len(), 65_536);
    }

    #[test]
    fn desktop_encoder_skips_redundant_scene_scanning() {
        assert!(!openh264_scene_change_detection());
    }
}
