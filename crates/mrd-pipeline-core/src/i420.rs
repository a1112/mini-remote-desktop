use crate::{CapturedFrame, FramePixelFormat, PipelineError};

pub fn i420_len(width: usize, height: usize) -> Result<usize, PipelineError> {
    if width == 0 || height == 0 || width % 2 != 0 || height % 2 != 0 {
        return Err(PipelineError::message(
            "I420 encoder input requires positive even dimensions",
        ));
    }
    width
        .checked_mul(height)
        .and_then(|pixels| pixels.checked_mul(3))
        .map(|bytes| bytes / 2)
        .ok_or_else(|| PipelineError::message("I420 buffer size overflow"))
}

pub fn write_i420(frame: &CapturedFrame, out: &mut [u8]) -> Result<(), PipelineError> {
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

    let expected_i420 = i420_len(frame.width, frame.height)?;
    if out.len() != expected_i420 {
        return Err(PipelineError::message(format!(
            "I420 scratch mismatch: expected {expected_i420}, got {}",
            out.len()
        )));
    }

    if frame.pixel_format == FramePixelFormat::Bgra32 {
        write_bgra_to_i420(&frame.data, frame.width, frame.height, out);
        return Ok(());
    }

    let y_size = frame.width * frame.height;
    let uv_size = y_size / 4;
    let (y_plane, uv_planes) = out.split_at_mut(y_size);
    let (u_plane, v_plane) = uv_planes.split_at_mut(uv_size);

    if frame.pixel_format == FramePixelFormat::Nv12 {
        y_plane.copy_from_slice(&frame.data[..y_size]);
        let uv_plane = &frame.data[y_size..expected_len];
        let chroma_width = frame.width / 2;
        for row in 0..frame.height / 2 {
            for col in 0..chroma_width {
                let nv12_index = row * frame.width + col * 2;
                let i420_index = row * chroma_width + col;
                u_plane[i420_index] = uv_plane[nv12_index];
                v_plane[i420_index] = uv_plane[nv12_index + 1];
            }
        }
        return Ok(());
    }

    let bytes_per_pixel = match frame.pixel_format {
        FramePixelFormat::Bgra32 | FramePixelFormat::Rgba32 => 4,
        FramePixelFormat::Rgb24 => 3,
        FramePixelFormat::Nv12 => unreachable!("NV12 was copied above"),
    };

    for block_y in (0..frame.height).step_by(2) {
        for block_x in (0..frame.width).step_by(2) {
            let p00 = read_rgb(frame, block_x, block_y, bytes_per_pixel);
            let p10 = read_rgb(frame, block_x + 1, block_y, bytes_per_pixel);
            let p01 = read_rgb(frame, block_x, block_y + 1, bytes_per_pixel);
            let p11 = read_rgb(frame, block_x + 1, block_y + 1, bytes_per_pixel);

            y_plane[block_y * frame.width + block_x] = rgb_to_y(p00);
            y_plane[block_y * frame.width + block_x + 1] = rgb_to_y(p10);
            y_plane[(block_y + 1) * frame.width + block_x] = rgb_to_y(p01);
            y_plane[(block_y + 1) * frame.width + block_x + 1] = rgb_to_y(p11);

            let avg = average_rgb([p00, p10, p01, p11]);
            let uv_index = (block_y / 2) * (frame.width / 2) + (block_x / 2);
            u_plane[uv_index] = rgb_to_u(avg);
            v_plane[uv_index] = rgb_to_v(avg);
        }
    }

    Ok(())
}

fn write_bgra_to_i420(data: &[u8], width: usize, height: usize, out: &mut [u8]) {
    let y_size = width * height;
    let uv_size = y_size / 4;
    let (y_plane, uv_planes) = out.split_at_mut(y_size);
    let (u_plane, v_plane) = uv_planes.split_at_mut(uv_size);

    for block_y in (0..height).step_by(2) {
        let top = &data[block_y * width * 4..(block_y + 1) * width * 4];
        let bottom = &data[(block_y + 1) * width * 4..(block_y + 2) * width * 4];
        let y_rows = &mut y_plane[block_y * width..(block_y + 2) * width];
        let (top_y, bottom_y) = y_rows.split_at_mut(width);
        let chroma_row = (block_y / 2) * (width / 2);

        for (pair_x, (top_pair, bottom_pair)) in top
            .as_chunks::<8>()
            .0
            .iter()
            .zip(bottom.as_chunks::<8>().0.iter())
            .enumerate()
        {
            let p00 = (top_pair[2], top_pair[1], top_pair[0]);
            let p10 = (top_pair[6], top_pair[5], top_pair[4]);
            let p01 = (bottom_pair[2], bottom_pair[1], bottom_pair[0]);
            let p11 = (bottom_pair[6], bottom_pair[5], bottom_pair[4]);
            let pixel_x = pair_x * 2;

            top_y[pixel_x] = rgb_to_y(p00);
            top_y[pixel_x + 1] = rgb_to_y(p10);
            bottom_y[pixel_x] = rgb_to_y(p01);
            bottom_y[pixel_x + 1] = rgb_to_y(p11);

            let avg = average_rgb([p00, p10, p01, p11]);
            let uv_index = chroma_row + pair_x;
            u_plane[uv_index] = rgb_to_u(avg);
            v_plane[uv_index] = rgb_to_v(avg);
        }
    }
}

fn read_rgb(frame: &CapturedFrame, x: usize, y: usize, bytes_per_pixel: usize) -> (u8, u8, u8) {
    let index = (y * frame.width + x) * bytes_per_pixel;
    match frame.pixel_format {
        FramePixelFormat::Bgra32 => (
            frame.data[index + 2],
            frame.data[index + 1],
            frame.data[index],
        ),
        FramePixelFormat::Rgba32 | FramePixelFormat::Rgb24 => (
            frame.data[index],
            frame.data[index + 1],
            frame.data[index + 2],
        ),
        FramePixelFormat::Nv12 => unreachable!("NV12 is not read as packed RGB"),
    }
}

fn average_rgb(pixels: [(u8, u8, u8); 4]) -> (u8, u8, u8) {
    let (mut r, mut g, mut b) = (0_u32, 0_u32, 0_u32);
    for (pr, pg, pb) in pixels {
        r += u32::from(pr);
        g += u32::from(pg);
        b += u32::from(pb);
    }

    ((r / 4) as u8, (g / 4) as u8, (b / 4) as u8)
}

fn rgb_to_y((r, g, b): (u8, u8, u8)) -> u8 {
    clamp_u8(((66 * i32::from(r) + 129 * i32::from(g) + 25 * i32::from(b) + 128) >> 8) + 16)
}

fn rgb_to_u((r, g, b): (u8, u8, u8)) -> u8 {
    clamp_u8(((-38 * i32::from(r) - 74 * i32::from(g) + 112 * i32::from(b) + 128) >> 8) + 128)
}

fn rgb_to_v((r, g, b): (u8, u8, u8)) -> u8 {
    clamp_u8(((112 * i32::from(r) - 94 * i32::from(g) - 18 * i32::from(b) + 128) >> 8) + 128)
}

fn clamp_u8(value: i32) -> u8 {
    value.clamp(0, 255) as u8
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore]
    fn perf_bgra_to_i420_reports_2k_latency_distribution() {
        let width = 2560;
        let height = 1440;
        let data = vec![127_u8; width * height * 4];
        let mut out = vec![0_u8; i420_len(width, height).expect("i420 size")];
        let mut samples = Vec::with_capacity(120);

        for _ in 0..120 {
            let started = std::time::Instant::now();
            write_bgra_to_i420(&data, width, height, &mut out);
            samples.push(started.elapsed().as_secs_f64() * 1000.0);
        }
        samples.sort_by(f64::total_cmp);
        let p50 = samples[samples.len() / 2];
        let p95 = samples[(samples.len() * 95 / 100).min(samples.len() - 1)];

        eprintln!("2K BGRA->I420 p50={p50:.3}ms p95={p95:.3}ms");
    }

    #[test]
    fn optimized_bgra_conversion_matches_reference_planes() {
        let pixels = [
            [0, 0, 255, 255],
            [0, 255, 0, 255],
            [255, 0, 0, 255],
            [255, 255, 255, 255],
            [16, 32, 64, 255],
            [64, 32, 16, 255],
            [10, 20, 30, 255],
            [30, 20, 10, 255],
            [90, 80, 70, 255],
            [70, 80, 90, 255],
            [1, 2, 3, 255],
            [253, 252, 251, 255],
            [40, 100, 200, 255],
            [200, 100, 40, 255],
            [128, 128, 128, 255],
            [0, 0, 0, 255],
        ];
        let data = pixels.into_iter().flatten().collect::<Vec<_>>();
        let frame = CapturedFrame::from_cpu(4, 4, FramePixelFormat::Bgra32, 0, data.clone());
        let mut expected = vec![0; i420_len(4, 4).expect("i420 size")];
        write_i420_reference(&frame, &mut expected);
        let mut actual = vec![0; expected.len()];

        write_bgra_to_i420(&data, 4, 4, &mut actual);

        assert_eq!(actual, expected);
    }

    fn write_i420_reference(frame: &CapturedFrame, out: &mut [u8]) {
        let y_size = frame.width * frame.height;
        let uv_size = y_size / 4;
        let (y_plane, uv_planes) = out.split_at_mut(y_size);
        let (u_plane, v_plane) = uv_planes.split_at_mut(uv_size);
        for block_y in (0..frame.height).step_by(2) {
            for block_x in (0..frame.width).step_by(2) {
                let p00 = read_rgb(frame, block_x, block_y, 4);
                let p10 = read_rgb(frame, block_x + 1, block_y, 4);
                let p01 = read_rgb(frame, block_x, block_y + 1, 4);
                let p11 = read_rgb(frame, block_x + 1, block_y + 1, 4);
                y_plane[block_y * frame.width + block_x] = rgb_to_y(p00);
                y_plane[block_y * frame.width + block_x + 1] = rgb_to_y(p10);
                y_plane[(block_y + 1) * frame.width + block_x] = rgb_to_y(p01);
                y_plane[(block_y + 1) * frame.width + block_x + 1] = rgb_to_y(p11);
                let avg = average_rgb([p00, p10, p01, p11]);
                let uv_index = (block_y / 2) * (frame.width / 2) + block_x / 2;
                u_plane[uv_index] = rgb_to_u(avg);
                v_plane[uv_index] = rgb_to_v(avg);
            }
        }
    }

    #[test]
    fn bgra_to_i420_writes_expected_limited_range_planes() {
        let frame = CapturedFrame::from_cpu(
            2,
            2,
            FramePixelFormat::Bgra32,
            0,
            [0, 0, 255, 255]
                .into_iter()
                .cycle()
                .take(2 * 2 * 4)
                .collect(),
        );
        let mut i420 = vec![0; i420_len(2, 2).expect("i420 size")];

        write_i420(&frame, &mut i420).expect("convert bgra to i420");

        assert_eq!(&i420[..4], &[82, 82, 82, 82]);
        assert_eq!(&i420[4..5], &[90]);
        assert_eq!(&i420[5..], &[240]);
    }
}
