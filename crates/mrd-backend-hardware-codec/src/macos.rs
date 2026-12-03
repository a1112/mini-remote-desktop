use std::ffi::c_void;
use std::ptr;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFArrayGetCount(array: *const c_void) -> isize;
    fn CFArrayGetValueAtIndex(array: *const c_void, index: isize) -> *const c_void;
    fn CFBooleanGetValue(value: *const c_void) -> u8;
    fn CFDictionaryGetValue(dictionary: *const c_void, key: *const c_void) -> *const c_void;
    fn CFNumberGetValue(number: *const c_void, value_type: isize, value: *mut c_void) -> u8;
    fn CFRelease(value: *const c_void);
}

#[link(name = "VideoToolbox", kind = "framework")]
unsafe extern "C" {
    static kVTVideoEncoderList_CodecType: *const c_void;
    static kVTVideoEncoderList_IsHardwareAccelerated: *const c_void;
    fn VTCopyVideoEncoderList(options: *const c_void, list: *mut *const c_void) -> i32;
    fn VTIsHardwareDecodeSupported(codec_type: u32) -> u8;
}

pub(super) fn probe_encoder(codec_type: u32) -> Result<String, String> {
    const CF_NUMBER_SINT32_TYPE: isize = 3;
    // VideoToolbox returns an owned array of dictionaries with documented CF value types.
    unsafe {
        let mut list = ptr::null();
        let status = VTCopyVideoEncoderList(ptr::null(), &mut list);
        if status != 0 || list.is_null() {
            if !list.is_null() {
                CFRelease(list);
            }
            return Err(format!("VideoToolbox encoder list unavailable ({status})"));
        }
        let available = (0..CFArrayGetCount(list)).any(|index| {
            let entry = CFArrayGetValueAtIndex(list, index);
            let hardware = CFDictionaryGetValue(entry, kVTVideoEncoderList_IsHardwareAccelerated);
            if hardware.is_null() || CFBooleanGetValue(hardware) == 0 {
                return false;
            }
            let codec = CFDictionaryGetValue(entry, kVTVideoEncoderList_CodecType);
            let mut fourcc = 0_u32;
            !codec.is_null()
                && CFNumberGetValue(
                    codec,
                    CF_NUMBER_SINT32_TYPE,
                    (&mut fourcc as *mut u32).cast(),
                ) != 0
                && fourcc == codec_type
        });
        CFRelease(list);
        if available {
            Ok("videotoolbox".to_string())
        } else {
            Err("VideoToolbox hardware encoder unavailable".to_string())
        }
    }
}

pub(super) fn probe_decoder(codec_type: u32) -> Result<String, String> {
    // The system can answer before the decoder receives bitstream parameters.
    if unsafe { VTIsHardwareDecodeSupported(codec_type) } != 0 {
        Ok("videotoolbox".to_string())
    } else {
        Err("VideoToolbox hardware decoder unavailable".to_string())
    }
}
