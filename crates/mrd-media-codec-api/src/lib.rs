//! Official codec backend interface. Native frame leases stay intact across it.
use mrd_pipeline_core::{ColorMode, PipelineError, VideoDecoder, VideoEncoder};
use mrd_plugin_api::{CapabilityTable, HARDWARE_CODEC};

#[derive(Clone, Copy)]
pub enum Encoder {
    VideoToolboxH264,
    VideoToolboxHevc,
    NvencH264,
    NvencH264AgentCapture,
    NvencHevcFast,
    NvencHevc,
    NvencHevcMain10,
    NvencAv1HighRefresh,
    NvencAv1HighRefreshDefaultBitrate,
    AomAv1,
}

#[derive(Clone, Copy)]
pub enum Probe {
    NvencH264,
    NvencHevc,
    NvencHevcMain10,
    NvencAv1,
    NvdecH264,
    NvdecHevc,
    NvdecHevcMain10,
    NvdecAv1,
    LinuxH264,
    LinuxHevc,
    LinuxHevcMain10,
    VideoToolboxH264Encode,
    VideoToolboxHevcEncode,
    VideoToolboxH264Decode,
    VideoToolboxHevcDecode,
}

pub type EncoderFactory = fn(
    Encoder,
    usize,
    usize,
    u32,
    u32,
    ColorMode,
) -> Result<Box<dyn VideoEncoder + Send>, PipelineError>;
pub type DecoderFactory = fn(&str) -> Result<Box<dyn VideoDecoder>, PipelineError>;

#[derive(Clone, Copy)]
pub struct HardwareCodecApi {
    pub encoder: EncoderFactory,
    pub decoder: DecoderFactory,
    pub probe: fn(Probe) -> Result<String, String>,
}

unsafe impl CapabilityTable for HardwareCodecApi {
    const ID: &'static str = "hardware-codec";
    const ROLE: u32 = HARDWARE_CODEC;
}
