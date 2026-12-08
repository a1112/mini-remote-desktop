use mrd_codec_av1::{Av1Decoder, Av1Encoder};
use mrd_pipeline_core::{CapturedFrame, FramePixelFormat, VideoDecoder, VideoEncoder};
use std::io::Write;
use std::process::{Command, Stdio};

const W: usize = 96;
const H: usize = 64;
const COUNT: usize = 6;
const FRAME_BYTES: usize = W * H * 3 / 2;

fn pixels(index: usize) -> Vec<u8> {
    let mut frame = vec![128; FRAME_BYTES];
    for row in frame[..W * H].chunks_exact_mut(W) {
        row[..W / 2].fill(30 + 5 * index as u8);
        row[W / 2..].fill(180 - 5 * index as u8);
    }
    frame
}

fn verify_luma(data: &[u8], pitch: usize, index: usize) {
    assert!(data[pitch * 20 + 16].abs_diff(30 + 5 * index as u8) < 8);
    assert!(data[pitch * 20 + 80].abs_diff(180 - 5 * index as u8) < 8);
}

fn ffmpeg(args: &[&str], input: &[u8]) -> Vec<u8> {
    let mut child = Command::new("ffmpeg")
        .args(["-nostdin", "-hide_banner", "-loglevel", "error"])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("FFmpeg must be installed for this test");
    let mut stdin = child.stdin.take().unwrap();
    let output = std::thread::scope(|scope| {
        let write = scope.spawn(move || stdin.write_all(input));
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        write.join().unwrap().unwrap();
        output.stdout
    });
    output
}

#[test]
#[ignore = "requires FFmpeg with dav1d and SVT-AV1"]
fn av1_access_units_interoperate_with_dav1d_and_svt() {
    // IVF only length-prefixes the unchanged AV1 access units, as the native transport does.
    let mut ivf = b"DKIF\0\0\x20\0AV01".to_vec();
    ivf.extend((W as u16).to_le_bytes());
    ivf.extend((H as u16).to_le_bytes());
    for value in [30u32, 1, COUNT as u32, 0] {
        ivf.extend(value.to_le_bytes());
    }
    let mut encoder = Av1Encoder::new(W, H, 30, 160_000).unwrap();
    let mut raw = Vec::new();
    for index in 0..COUNT {
        let data = pixels(index);
        // The two source chroma planes are neutral, so these bytes are also valid planar I420.
        raw.extend_from_slice(&data);
        let frame =
            CapturedFrame::from_cpu(W, H, FramePixelFormat::Nv12, index as u64 * 33_333, data);
        let units = encoder.encode(&frame).unwrap();
        assert_eq!(units.len(), 1);
        ivf.extend((units[0].bytes.len() as u32).to_le_bytes());
        ivf.extend((index as u64).to_le_bytes());
        ivf.extend_from_slice(&units[0].bytes);
    }
    let decoded = ffmpeg(
        &[
            "-threads", "1", "-c:v", "libdav1d", "-f", "ivf", "-i", "pipe:0", "-pix_fmt",
            "yuv420p", "-f", "rawvideo", "pipe:1",
        ],
        &ivf,
    );
    assert_eq!(decoded.len(), COUNT * FRAME_BYTES);
    for (index, frame) in decoded.chunks_exact(FRAME_BYTES).enumerate() {
        verify_luma(frame, W, index);
    }

    let external = ffmpeg(
        &[
            "-f",
            "rawvideo",
            "-pix_fmt",
            "yuv420p",
            "-s",
            "96x64",
            "-r",
            "30",
            "-i",
            "pipe:0",
            "-c:v",
            "libsvtav1",
            "-preset",
            "12",
            "-crf",
            "35",
            "-g",
            "1",
            "-svtav1-params",
            "lp=1",
            "-f",
            "ivf",
            "pipe:1",
        ],
        &raw,
    );
    assert_eq!(&external[8..12], b"AV01");
    let mut decoder = Av1Decoder::new().unwrap();
    let mut bytes = &external[32..];
    let mut frames = 0;
    while !bytes.is_empty() {
        let len = u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize;
        decoder.push_access_unit(&bytes[12..12 + len]).unwrap();
        bytes = &bytes[12 + len..];
        for frame in decoder.drain_decoded_frames() {
            assert_eq!((frame.width, frame.height), (W, H));
            let (nv12, pitch) = frame.cpu_nv12().unwrap();
            verify_luma(nv12, pitch, frames);
            frames += 1;
        }
    }
    assert_eq!(frames, COUNT);
}
