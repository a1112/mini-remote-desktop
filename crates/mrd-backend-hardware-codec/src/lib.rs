use mrd_media_codec_api::{Encoder, HardwareCodecApi, Probe};
use mrd_pipeline_core::{ColorMode, PipelineError, VideoDecoder, VideoEncoder};
use mrd_plugin_api::{publish_capability, HARDWARE_CODEC};
use std::ffi::c_void;

#[cfg(target_os = "macos")]
mod macos;

#[allow(unused_variables)]
fn encoder(
    kind: Encoder,
    width: usize,
    height: usize,
    fps: u32,
    bitrate: u32,
    color: ColorMode,
) -> Result<Box<dyn VideoEncoder + Send>, PipelineError> {
    #[cfg(target_os = "macos")]
    use mrd_codec_videotoolbox::{VideoToolboxH264Encoder, VideoToolboxHevcEncoder};
    #[cfg(any(windows, target_os = "linux"))]
    use mrd_encode_nvenc::{NvencH264Encoder, NvencHevcEncoder};
    #[cfg(windows)]
    use mrd_encode_nvenc_av1::NvencAv1Encoder;

    match kind {
        Encoder::AomAv1 if color == ColorMode::Full => Ok(Box::new(
            mrd_codec_av1::Av1Encoder::new(width, height, fps, bitrate)?,
        )),
        #[cfg(target_os = "macos")]
        Encoder::VideoToolboxH264 => Ok(Box::new(VideoToolboxH264Encoder::new_with_bitrate(
            width, height, fps, bitrate,
        )?)),
        #[cfg(target_os = "macos")]
        Encoder::VideoToolboxHevc => Ok(Box::new(VideoToolboxHevcEncoder::new_with_bitrate(
            width, height, fps, bitrate,
        )?)),
        #[cfg(windows)]
        Encoder::NvencH264AgentCapture => Ok(Box::new(
            NvencH264Encoder::new_max_speed_with_bitrate_and_access_unit_limit(
                width,
                height,
                fps,
                bitrate,
                mrd_plugin_api::AGENT_CAPTURE_MAX_ACCESS_UNIT_BYTES,
            )?
            .with_color_mode(color),
        )),
        #[cfg(any(windows, target_os = "linux"))]
        Encoder::NvencH264 => Ok(Box::new(
            NvencH264Encoder::new_max_speed_with_bitrate(width, height, fps, bitrate)?
                .with_color_mode(color),
        )),
        #[cfg(any(windows, target_os = "linux"))]
        Encoder::NvencHevcFast => Ok(Box::new(
            NvencHevcEncoder::new_max_speed_with_bitrate(width, height, fps, bitrate)?
                .with_color_mode(color),
        )),
        #[cfg(any(windows, target_os = "linux"))]
        Encoder::NvencHevc => Ok(Box::new(
            NvencHevcEncoder::new_main_with_bitrate(width, height, fps, bitrate)?
                .with_color_mode(color),
        )),
        #[cfg(any(windows, target_os = "linux"))]
        Encoder::NvencHevcMain10 => Ok(Box::new(
            NvencHevcEncoder::new_main10_with_bitrate(width, height, fps, bitrate)?
                .with_color_mode(color),
        )),
        #[cfg(windows)]
        Encoder::NvencAv1HighRefresh => Ok(Box::new(
            NvencAv1Encoder::new_high_refresh_rate_with_bitrate(width, height, fps, bitrate)?,
        )),
        #[cfg(windows)]
        Encoder::NvencAv1HighRefreshDefaultBitrate => Ok(Box::new(
            NvencAv1Encoder::new_high_refresh_rate(width, height, fps)?,
        )),
        _ => Err(PipelineError::message(
            "encoder unavailable on this platform",
        )),
    }
}

fn decoder(id: &str) -> Result<Box<dyn VideoDecoder>, PipelineError> {
    if id == "libaom_av1" {
        return Ok(Box::new(mrd_codec_av1::Av1Decoder::new()?));
    }
    #[cfg(target_os = "macos")]
    match id {
        "videotoolbox" => {
            return Ok(Box::new(
                mrd_codec_videotoolbox::VideoToolboxH264Decoder::new()?,
            ));
        }
        "videotoolbox_hevc" => {
            return Ok(Box::new(
                mrd_codec_videotoolbox::VideoToolboxHevcDecoder::new()?,
            ));
        }
        _ => {}
    }
    mrd_decode::create_decoder(id)
}

fn probe(kind: Probe) -> Result<String, String> {
    #[cfg(any(windows, target_os = "linux"))]
    use mrd_encode_nvenc::{NvencH264Encoder, NvencHevcEncoder};
    match kind {
        #[cfg(any(windows, target_os = "linux"))]
        Probe::NvencH264 => NvencH264Encoder::probe_h264_available()
            .map(|_| String::new())
            .map_err(|e| e.to_string()),
        #[cfg(any(windows, target_os = "linux"))]
        Probe::NvencHevc => NvencHevcEncoder::probe_hevc_available()
            .map(|_| String::new())
            .map_err(|e| e.to_string()),
        #[cfg(any(windows, target_os = "linux"))]
        Probe::NvencHevcMain10 => NvencHevcEncoder::probe_hevc_main10_available()
            .map(|_| String::new())
            .map_err(|e| e.to_string()),
        #[cfg(windows)]
        Probe::NvencAv1 => mrd_encode_nvenc_av1::NvencAv1Encoder::probe_av1_available()
            .map(|_| String::new())
            .map_err(|e| e.to_string()),
        #[cfg(any(windows, target_os = "linux"))]
        Probe::NvdecH264 => mrd_decode_nvdec::probe_h264_available().map(|_| String::new()),
        #[cfg(any(windows, target_os = "linux"))]
        Probe::NvdecHevc => mrd_decode_nvdec::probe_hevc_available().map(|_| String::new()),
        #[cfg(any(windows, target_os = "linux"))]
        Probe::NvdecHevcMain10 => {
            mrd_decode_nvdec::probe_hevc_main10_available().map(|_| String::new())
        }
        #[cfg(any(windows, target_os = "linux"))]
        Probe::NvdecAv1 => mrd_decode_nvdec::probe_av1_available().map(|_| String::new()),
        Probe::LinuxH264 => {
            mrd_decode::probe_linux_h264_hardware_available().map_err(|e| e.to_string())
        }
        Probe::LinuxHevc => {
            mrd_decode::probe_linux_hevc_hardware_available().map_err(|e| e.to_string())
        }
        Probe::LinuxHevcMain10 => {
            mrd_decode::probe_linux_hevc_main10_hardware_available().map_err(|e| e.to_string())
        }
        #[cfg(target_os = "macos")]
        Probe::VideoToolboxH264Encode => macos::probe_encoder(u32::from_be_bytes(*b"avc1")),
        #[cfg(target_os = "macos")]
        Probe::VideoToolboxHevcEncode => macos::probe_encoder(u32::from_be_bytes(*b"hvc1")),
        #[cfg(target_os = "macos")]
        Probe::VideoToolboxH264Decode => macos::probe_decoder(u32::from_be_bytes(*b"avc1")),
        #[cfg(target_os = "macos")]
        Probe::VideoToolboxHevcDecode => macos::probe_decoder(u32::from_be_bytes(*b"hvc1")),
        _ => Err("hardware probe unavailable on this platform".into()),
    }
}

/// # Safety
/// The caller must follow the official capability query contract.
#[no_mangle]
pub unsafe extern "C" fn mrd_capability_query_v1(
    epoch: *const [u8; 32],
    role: u32,
    table_size: usize,
    out: *mut c_void,
) -> i32 {
    publish_capability(
        epoch,
        role,
        table_size,
        out,
        HARDWARE_CODEC,
        HardwareCodecApi {
            encoder,
            decoder,
            probe,
        },
    )
}
