use mrd_kernel::{BackendSource, CapabilityCache};
use mrd_media_codec_api::HardwareCodecApi;
use mrd_pipeline_core::{ColorMode, PipelineError, VideoDecoder, VideoEncoder};
use mrd_plugin_api::{CapabilityTable, HARDWARE_CODEC};

pub(crate) use mrd_media_codec_api::Encoder;
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
pub(crate) use mrd_media_codec_api::Probe;

static INSTALLED: CapabilityCache<HardwareCodecApi> =
    CapabilityCache::new(HardwareCodecApi::ID, HARDWARE_CODEC);

fn api(source: &BackendSource) -> Result<HardwareCodecApi, PipelineError> {
    let table = match source {
        BackendSource::Installed => INSTALLED.get().copied(),
        BackendSource::Embedded(_) => source.capability(HardwareCodecApi::ID, HARDWARE_CODEC),
    };
    table.map_err(|error| PipelineError::message(format!("{error:#}")))
}

pub(crate) fn encoder(
    source: &BackendSource,
    kind: Encoder,
    width: usize,
    height: usize,
    fps: u32,
    bitrate: u32,
    color: ColorMode,
) -> Result<Box<dyn VideoEncoder + Send>, PipelineError> {
    (api(source)?.encoder)(kind, width, height, fps, bitrate, color)
}

pub(crate) fn decoder(
    source: &BackendSource,
    id: &str,
) -> Result<Box<dyn VideoDecoder>, PipelineError> {
    (api(source)?.decoder)(id)
}

#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
pub(crate) fn probe(source: &BackendSource, kind: Probe) -> Result<String, String> {
    let api = api(source).map_err(|error| error.to_string())?;
    (api.probe)(kind)
}
