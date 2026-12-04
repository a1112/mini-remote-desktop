use mrd_decode_openh264::H264SoftwareDecoder;
use mrd_encode_openh264::OpenH264Encoder;
use mrd_pipeline_core::{
    CapturedFrame, DecodedFrameData, FramePixelFormat, VideoDecoder, VideoEncoder,
};
use mrd_plugin_api::*;
use std::{
    ffi::c_void,
    mem::size_of,
    panic::{catch_unwind, AssertUnwindSafe},
    ptr, slice,
};

enum Codec {
    Encoder(OpenH264Encoder),
    Decoder(H264SoftwareDecoder),
}

unsafe extern "C" fn create(config: *const CodecConfig, out: *mut *mut c_void) -> i32 {
    if out.is_null() || config.is_null() {
        return INVALID;
    }
    *out = ptr::null_mut();
    catch_unwind(AssertUnwindSafe(|| {
        let c = *config;
        let codec = match c.role {
            ENCODE | ENCODE_AGENT_CAPTURE => {
                if c.width == 0 || c.height == 0 || c.width > 8192 || c.height > 8192 || c.fps == 0
                {
                    return INVALID;
                }
                let (w, h) = (c.width as usize, c.height as usize);
                let result = if c.role == ENCODE_AGENT_CAPTURE {
                    OpenH264Encoder::new_with_bitrate_and_access_unit_limit(
                        w,
                        h,
                        c.fps,
                        c.bitrate,
                        AGENT_CAPTURE_MAX_ACCESS_UNIT_BYTES,
                    )
                } else if c.bitrate == 0 {
                    OpenH264Encoder::new(w, h, c.fps)
                } else {
                    OpenH264Encoder::new_with_bitrate(w, h, c.fps, c.bitrate)
                };
                result.map(Codec::Encoder)
            }
            DECODE => H264SoftwareDecoder::new().map(Codec::Decoder),
            _ => return INVALID,
        };
        match codec {
            Ok(codec) => {
                *out = Box::into_raw(Box::new(codec)).cast();
                OK
            }
            Err(_) => FAILED,
        }
    }))
    .unwrap_or(FAILED)
}

unsafe extern "C" fn process(
    instance: *mut c_void,
    input: *const Packet,
    emit: Option<Emit>,
    user: *mut c_void,
) -> i32 {
    let (Some(codec), Some(input), Some(emit)) =
        (instance.cast::<Codec>().as_mut(), input.as_ref(), emit)
    else {
        return INVALID;
    };
    if input.data.is_null() || input.len == 0 || input.len > 256 * 1024 * 1024 {
        return INVALID;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let data = slice::from_raw_parts(input.data, input.len);
        match codec {
            Codec::Encoder(encoder) => {
                let format = match input.format {
                    RGB => FramePixelFormat::Rgb24,
                    BGRA => FramePixelFormat::Bgra32,
                    RGBA => FramePixelFormat::Rgba32,
                    NV12 => FramePixelFormat::Nv12,
                    _ => return INVALID,
                };
                if input.keyframe != 0 {
                    encoder.request_keyframe();
                }
                let frame = CapturedFrame::from_cpu(
                    input.width as usize,
                    input.height as usize,
                    format,
                    input.timestamp_us,
                    data.to_vec(),
                );
                let Ok(units) = encoder.encode(&frame) else {
                    return FAILED;
                };
                for unit in units {
                    let packet = Packet {
                        format: H264,
                        width: input.width,
                        height: input.height,
                        row_pitch: 0,
                        uv_pitch: 0,
                        keyframe: u32::from(unit.is_keyframe),
                        timestamp_us: unit.timestamp_us,
                        data: unit.bytes.as_ptr(),
                        len: unit.bytes.len(),
                    };
                    let result = emit(user, &packet);
                    if result != OK {
                        return result;
                    }
                }
            }
            Codec::Decoder(decoder) => {
                if input.format != H264 {
                    return INVALID;
                }
                if decoder.push_access_unit(data).is_err() {
                    return FAILED;
                }
                for frame in decoder.drain_decoded_frames() {
                    let DecodedFrameData::CpuI420 {
                        data,
                        y_pitch,
                        uv_pitch,
                    } = frame.data
                    else {
                        return FAILED;
                    };
                    let packet = Packet {
                        format: I420,
                        width: frame.width as u32,
                        height: frame.height as u32,
                        row_pitch: y_pitch as u32,
                        uv_pitch: uv_pitch as u32,
                        keyframe: 0,
                        timestamp_us: input.timestamp_us,
                        data: data.as_ptr(),
                        len: data.len(),
                    };
                    let result = emit(user, &packet);
                    if result != OK {
                        return result;
                    }
                }
            }
        }
        OK
    }))
    .unwrap_or(FAILED)
}

unsafe extern "C" fn destroy(instance: *mut c_void) {
    if !instance.is_null() {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            drop(Box::from_raw(instance.cast::<Codec>()))
        }));
    }
}

/// # Safety
/// The caller supplies writable, naturally aligned storage of at least out_size bytes.
#[no_mangle]
pub unsafe extern "C" fn mrd_plugin_query_v1(
    abi: u32,
    out_size: usize,
    out: *mut PluginApi,
) -> i32 {
    if abi != ABI_V1 || out_size < size_of::<PluginApi>() {
        return INCOMPATIBLE;
    }
    if out.is_null() {
        return INVALID;
    }
    out.write(PluginApi {
        abi_major: ABI_V1,
        struct_size: size_of::<PluginApi>() as u32,
        roles: ENCODE | DECODE,
        create: Some(create),
        process: Some(process),
        destroy: Some(destroy),
    });
    OK
}
