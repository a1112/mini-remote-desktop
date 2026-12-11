//! Half-resolution video for the MDH3 format. The full-resolution desktop path
//! never calls these conversions. U and V are sampled independently in each pair.
use super::{CodecError, Nv12Size};
use mrd_pipeline_core::{CapturedFrame, DecodedFrame};

pub(super) fn downsample(frame: &CapturedFrame, half: &mut CapturedFrame) {
    let (luma, chroma) = frame.data.split_at(frame.width * frame.height);
    let (out_y, out_uv) = half.data.split_at_mut(half.width * half.height);
    average_plane::<1>(luma, frame.width, out_y);
    average_plane::<2>(chroma, frame.width, out_uv);
    half.timestamp_us = frame.timestamp_us;
}

fn average_plane<const CHANNELS: usize>(input: &[u8], stride: usize, output: &mut [u8]) {
    for (rows, target) in input
        .chunks_exact(2 * stride)
        .zip(output.chunks_exact_mut(stride / 2))
    {
        let (top, bottom) = rows.split_at(stride);
        for (x, target_pixel) in target.chunks_exact_mut(CHANNELS).enumerate() {
            let start = 2 * CHANNELS * x;
            for (c, out) in target_pixel.iter_mut().enumerate() {
                let x = start + c;
                let sum = u16::from(top[x])
                    + u16::from(top[x + CHANNELS])
                    + u16::from(bottom[x])
                    + u16::from(bottom[x + CHANNELS]);
                *out = ((sum + 2) / 4) as u8;
            }
        }
    }
}

pub(super) fn expand(frame: DecodedFrame, full: Nv12Size) -> Result<DecodedFrame, CodecError> {
    let (input, pitch) = frame
        .cpu_nv12()
        .ok_or(CodecError::Invalid("NV12 video output required"))?;
    if (frame.width, frame.height) != (full.width / 2, full.height / 2)
        || pitch < frame.width
        || pitch
            .checked_mul(frame.height + frame.height / 2)
            .is_none_or(|len| input.len() < len)
    {
        return Err(CodecError::Geometry);
    }
    let (y, uv) = input.split_at(pitch * frame.height);
    let mut output = vec![0; full.frame_len()];
    let (out_y, out_uv) = output.split_at_mut(full.width * full.height);
    double_plane::<1>(y, pitch, full.width, out_y);
    double_plane::<2>(uv, pitch, full.width, out_uv);
    Ok(DecodedFrame::from_cpu_nv12(
        full.width,
        full.height,
        frame.timestamp_us,
        full.width,
        output,
    ))
}

fn double_plane<const CHANNELS: usize>(
    input: &[u8],
    pitch: usize,
    width: usize,
    output: &mut [u8],
) {
    for (source, pair) in input
        .chunks_exact(pitch)
        .zip(output.chunks_exact_mut(2 * width))
    {
        let (row, duplicate) = pair.split_at_mut(width);
        for (pixel, dst) in source[..width / 2]
            .chunks_exact(CHANNELS)
            .zip(row.chunks_exact_mut(CHANNELS * 2))
        {
            let (left, right) = dst.split_at_mut(CHANNELS);
            left.copy_from_slice(pixel);
            right.copy_from_slice(pixel);
        }
        duplicate.copy_from_slice(row);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mrd_pipeline_core::FramePixelFormat;

    #[test]
    fn box_filter_and_display_expansion_keep_uv_order_pts_and_ignore_row_padding() {
        let full = Nv12Size::new(8, 8).unwrap();
        let mut pixels: Vec<u8> = (0..64).collect();
        for i in 0..16 {
            pixels.extend_from_slice(&[10 + i, 200 - i]);
        }
        let source = CapturedFrame::from_cpu(8, 8, FramePixelFormat::Nv12, 314159, pixels);
        let mut small = CapturedFrame::from_cpu(4, 4, FramePixelFormat::Nv12, 0, vec![0; 24]);
        downsample(&source, &mut small);
        assert_eq!(small.timestamp_us, 314159);
        assert_eq!(&small.data[..4], &[5, 7, 9, 11]);
        assert_eq!(&small.data[16..20], &[13, 198, 15, 196]);
        let padded: Vec<_> = small
            .data
            .chunks_exact(4)
            .flat_map(|row| row.iter().copied().chain([255, 255]))
            .collect();
        let result = expand(DecodedFrame::from_cpu_nv12(4, 4, 314159, 6, padded), full).unwrap();
        let (out, pitch) = result.cpu_nv12().unwrap();
        assert_eq!(
            (result.width, result.height, pitch, result.timestamp_us),
            (8, 8, 8, 314159)
        );
        assert_eq!(&out[0..8], &[5, 5, 7, 7, 9, 9, 11, 11]);
        assert_eq!(&out[..8], &out[8..16]);
        assert_eq!(&out[64..72], &[13, 198, 13, 198, 15, 196, 15, 196]);
    }
}
