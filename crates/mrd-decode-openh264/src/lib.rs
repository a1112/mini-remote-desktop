use mrd_pipeline_core::{DecodedFrame as CoreDecodedFrame, PipelineError, VideoDecoder};
use openh264::{
    decoder::{DecodedYUV, Decoder as OpenH264Decoder},
    formats::YUVSource,
};

pub struct H264SoftwareDecoder {
    decoder: OpenH264Decoder,
    decoded_frames: Vec<CoreDecodedFrame>,
}

impl H264SoftwareDecoder {
    pub fn new() -> Result<Self, PipelineError> {
        Ok(Self {
            decoder: OpenH264Decoder::new()
                .map_err(|e| PipelineError::Message(format!("openh264 init failed: {e}")))?,
            decoded_frames: Vec::new(),
        })
    }
}

impl VideoDecoder for H264SoftwareDecoder {
    fn push_access_unit(&mut self, access_unit: &[u8]) -> Result<(), PipelineError> {
        let decoded_frame = match self.decoder.decode(access_unit) {
            Ok(Some(decoded)) => Some(decoded_yuv_to_i420_frame(&decoded, 0)?),
            Ok(None) => None,
            Err(e) => {
                return Err(PipelineError::Message(format!(
                    "openh264 decode failed: {e}"
                )))
            }
        };

        if let Some(frame) = decoded_frame {
            self.decoded_frames.push(frame);
        }

        Ok(())
    }

    fn drain_decoded_frames(&mut self) -> Vec<CoreDecodedFrame> {
        std::mem::take(&mut self.decoded_frames)
    }
}

fn decoded_yuv_to_i420_frame(
    decoded: &DecodedYUV<'_>,
    timestamp_us: u64,
) -> Result<CoreDecodedFrame, PipelineError> {
    let (width, height) = decoded.dimensions();
    let (y, u, v) = decoded.strides();
    let data = mrd_pipeline_core::pack_i420_planes(
        width,
        height,
        [(decoded.y(), y), (decoded.u(), u), (decoded.v(), v)],
    )?;
    Ok(CoreDecodedFrame::from_cpu_i420(
        width,
        height,
        timestamp_us,
        width,
        width.div_ceil(2),
        data,
    ))
}
