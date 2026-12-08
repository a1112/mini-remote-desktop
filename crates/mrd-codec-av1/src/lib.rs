//! Realtime AV1 Main, 8-bit 4:2:0, backed by the bundled AOM reference codec.
use libaom_sys as aom;
use mrd_pipeline_core::{
    i420_len, write_i420, CapturedFrame, DecodedFrame, EncodedAccessUnit, PipelineError,
    VideoCodec, VideoDecoder, VideoEncoder,
};
use std::{ffi::CStr, mem::MaybeUninit, ptr, slice};

fn check(status: aom::aom_codec_err_t) -> Result<(), PipelineError> {
    if status == aom::AOM_CODEC_OK {
        return Ok(());
    }
    // libaom returns a static, non-null error string for every status.
    let reason = unsafe { CStr::from_ptr(aom::aom_codec_err_to_string(status)) };
    Err(PipelineError::message(format!(
        "libaom: {}",
        reason.to_string_lossy()
    )))
}

// Each initialized context lives at one stable address and is only used through &mut self.
struct Context(Box<aom::aom_codec_ctx_t>);
unsafe impl Send for Context {}
impl Drop for Context {
    fn drop(&mut self) {
        unsafe {
            aom::aom_codec_destroy(&mut *self.0);
        }
    }
}

pub struct Av1Encoder {
    context: Context,
    width: usize,
    height: usize,
    i420: Vec<u8>,
    frame_index: i64,
    force_key: bool,
}

impl Av1Encoder {
    pub fn new(width: usize, height: usize, fps: u32, bitrate: u32) -> Result<Self, PipelineError> {
        let len = i420_len(width, height)?;
        if width > 8192 || height > 8192 || !(1..=240).contains(&fps) || bitrate == 0 {
            return Err(PipelineError::message("unsupported AV1 encoder profile"));
        }
        // The C interface initializes every field of cfg and ctx on success.
        let context = unsafe {
            let iface = aom::aom_codec_av1_cx();
            let mut cfg = MaybeUninit::uninit();
            check(aom::aom_codec_enc_config_default(
                iface,
                cfg.as_mut_ptr(),
                aom::AOM_USAGE_REALTIME,
            ))?;
            let mut cfg = cfg.assume_init();
            cfg.g_w = width as u32;
            cfg.g_h = height as u32;
            cfg.g_timebase.num = 1;
            cfg.g_timebase.den = fps as i32;
            cfg.g_threads = 4;
            cfg.g_lag_in_frames = 0;
            cfg.rc_dropframe_thresh = 0;
            cfg.rc_end_usage = aom::AOM_CBR;
            cfg.rc_target_bitrate = bitrate.div_ceil(1000);
            cfg.kf_max_dist = fps.saturating_mul(4);
            let mut raw = Box::<aom::aom_codec_ctx_t>::new_uninit();
            check(aom::aom_codec_enc_init_ver(
                raw.as_mut_ptr(),
                iface,
                &cfg,
                0,
                aom::AOM_ENCODER_ABI_VERSION as i32,
            ))?;
            let mut ctx = Context(raw.assume_init());
            check(aom::aom_codec_control(
                &mut *ctx.0,
                aom::AOME_SET_CPUUSED as i32,
                10i32,
            ))?;
            check(aom::aom_codec_control(
                &mut *ctx.0,
                aom::AV1E_SET_ROW_MT as i32,
                1u32,
            ))?;
            ctx
        };
        Ok(Self {
            context,
            width,
            height,
            i420: vec![0; len],
            frame_index: 0,
            force_key: true,
        })
    }
}

impl VideoEncoder for Av1Encoder {
    fn request_keyframe(&mut self) {
        self.force_key = true;
    }

    fn encode(&mut self, frame: &CapturedFrame) -> Result<Vec<EncodedAccessUnit>, PipelineError> {
        if (frame.width, frame.height) != (self.width, self.height) {
            return Err(PipelineError::message("AV1 capture dimensions changed"));
        }
        write_i420(frame, &mut self.i420)?;
        let mut units = Vec::new();
        // img borrows our packed allocation. Encode finishes before it can be mutated.
        unsafe {
            let mut img = MaybeUninit::uninit();
            let image = aom::aom_img_wrap(
                img.as_mut_ptr(),
                aom::AOM_IMG_FMT_I420,
                self.width as u32,
                self.height as u32,
                1,
                self.i420.as_mut_ptr(),
            );
            if image.is_null() {
                return Err(PipelineError::message("invalid AV1 input image"));
            }
            let flags = if self.force_key {
                aom::AOM_EFLAG_FORCE_KF as aom::aom_enc_frame_flags_t
            } else {
                0
            };
            let ctx = &mut *self.context.0;
            check(aom::aom_codec_encode(
                ctx,
                image,
                self.frame_index,
                1,
                flags,
            ))?;
            let mut iter = ptr::null();
            while let Some(packet) = aom::aom_codec_get_cx_data(ctx, &mut iter).as_ref() {
                if packet.kind != aom::AOM_CODEC_CX_FRAME_PKT {
                    continue;
                }
                let encoded = packet.data.frame;
                if encoded.pts != self.frame_index || encoded.buf.is_null() || encoded.sz == 0 {
                    return Err(PipelineError::message("unexpected AV1 realtime packet"));
                }
                units.push(EncodedAccessUnit {
                    codec: VideoCodec::Av1,
                    timestamp_us: frame.timestamp_us,
                    is_keyframe: encoded.flags & aom::AOM_FRAME_IS_KEY != 0,
                    bytes: slice::from_raw_parts(encoded.buf.cast(), encoded.sz).to_vec(),
                });
            }
        }
        self.force_key = false;
        self.frame_index += 1;
        Ok(units)
    }
}

pub struct Av1Decoder {
    context: Context,
    frames: Vec<DecodedFrame>,
}

impl Av1Decoder {
    pub fn new() -> Result<Self, PipelineError> {
        let cfg = aom::aom_codec_dec_cfg {
            threads: 4,
            w: 0,
            h: 0,
            allow_lowbitdepth: 1,
        };
        let mut raw = Box::<aom::aom_codec_ctx_t>::new_uninit();
        let context = unsafe {
            check(aom::aom_codec_dec_init_ver(
                raw.as_mut_ptr(),
                aom::aom_codec_av1_dx(),
                &cfg,
                0,
                aom::AOM_DECODER_ABI_VERSION as i32,
            ))?;
            Context(raw.assume_init())
        };
        Ok(Self {
            context,
            frames: Vec::new(),
        })
    }
}

// The decoder owns the planes until the next decode. Copy only visible rows, omitting stride padding.
unsafe fn copy_nv12(image: &aom::aom_image_t) -> Result<DecodedFrame, PipelineError> {
    let (width, height) = (image.d_w as usize, image.d_h as usize);
    let len = i420_len(width, height)?;
    if image.fmt != aom::AOM_IMG_FMT_I420 || image.bit_depth != 8 || width > 8192 || height > 8192 {
        return Err(PipelineError::message("unsupported AV1 output format"));
    }
    let row = |plane: usize, y: usize, count: usize| -> Result<&[u8], PipelineError> {
        let stride = usize::try_from(image.stride[plane]).unwrap_or(0);
        if image.planes[plane].is_null() || stride < count {
            return Err(PipelineError::message("invalid AV1 output plane"));
        }
        Ok(slice::from_raw_parts(
            image.planes[plane].add(y * stride),
            count,
        ))
    };
    let mut nv12 = Vec::with_capacity(len);
    for y in 0..height {
        nv12.extend_from_slice(row(0, y, width)?);
    }
    for y in 0..height / 2 {
        for (&u, &v) in row(1, y, width / 2)?.iter().zip(row(2, y, width / 2)?) {
            nv12.extend_from_slice(&[u, v]);
        }
    }
    Ok(DecodedFrame::from_cpu_nv12(width, height, 0, width, nv12))
}

impl VideoDecoder for Av1Decoder {
    fn push_access_unit(&mut self, bytes: &[u8]) -> Result<(), PipelineError> {
        if bytes.is_empty() {
            return Err(PipelineError::message("empty AV1 access unit"));
        }
        let ctx = &mut *self.context.0;
        unsafe {
            check(aom::aom_codec_decode(
                ctx,
                bytes.as_ptr(),
                bytes.len(),
                ptr::null_mut(),
            ))?;
            let mut iter = ptr::null();
            while let Some(image) = aom::aom_codec_get_frame(ctx, &mut iter).as_ref() {
                self.frames.push(copy_nv12(image)?);
            }
        }
        Ok(())
    }
    fn drain_decoded_frames(&mut self) -> Vec<DecodedFrame> {
        std::mem::take(&mut self.frames)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mrd_pipeline_core::FramePixelFormat;

    #[test]
    fn realtime_frames_keep_capture_time_and_requested_keyframe_restarts_a_decoder() {
        let mut encoder = Av1Encoder::new(96, 64, 30, 120_000).unwrap();
        let mut decoder = Av1Decoder::new().unwrap();
        for index in 0..9u64 {
            if index == 5 {
                encoder.request_keyframe();
                decoder = Av1Decoder::new().unwrap();
            }
            let mut pixels = vec![128; 96 * 64 * 3 / 2];
            for y in 0..64 {
                pixels[y * 96..y * 96 + 48].fill(32 + index as u8);
            }
            let pts = 907_123 + 33_333 * index;
            let frame = CapturedFrame::from_cpu(96, 64, FramePixelFormat::Nv12, pts, pixels);
            let units = encoder.encode(&frame).unwrap();
            assert_eq!(units.len(), 1);
            let unit = &units[0];
            assert_eq!((unit.codec, unit.timestamp_us), (VideoCodec::Av1, pts));
            if index == 0 || index == 5 {
                assert!(unit.is_keyframe);
            }
            decoder.push_access_unit(&unit.bytes).unwrap();
            let frames = decoder.drain_decoded_frames();
            assert_eq!(frames.len(), 1);
            let (nv12, pitch) = frames[0].cpu_nv12().unwrap();
            assert!(nv12[pitch * 20 + 20].abs_diff(32 + index as u8) <= 6);
            assert!(nv12[pitch * 20 + 75].abs_diff(128) <= 6);
        }
    }

    #[test]
    fn rejects_invalid_profiles_and_corrupt_video() {
        assert!(Av1Encoder::new(63, 64, 30, 120_000).is_err());
        assert!(Av1Encoder::new(64, 64, 0, 120_000).is_err());
        let mut decoder = Av1Decoder::new().unwrap();
        assert!(decoder.push_access_unit(&[0xff; 32]).is_err());
        assert!(decoder.drain_decoded_frames().is_empty());
    }
}
