use mrd_audio::AudioCapability;
use std::ffi::c_void;

#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "macos")]
const NATIVE_AUDIO: AudioCapability = AudioCapability {
    system_audio_supported: true,
    start_capture: macos::start_capture,
    start_playback: macos::start_playback,
};

#[cfg(not(target_os = "macos"))]
const NATIVE_AUDIO: AudioCapability = AudioCapability {
    system_audio_supported: false,
    start_capture: |_| anyhow::bail!("system audio capture is unavailable on this platform"),
    start_playback: |_| anyhow::bail!("system audio playback is unavailable on this platform"),
};

/// # Safety
/// The epoch pointer and output storage must satisfy the official capability query ABI.
#[no_mangle]
pub unsafe extern "C" fn mrd_capability_query_v1(
    epoch: *const [u8; 32],
    role: u32,
    table_size: usize,
    out: *mut c_void,
) -> i32 {
    mrd_plugin_api::publish_capability(
        epoch,
        role,
        table_size,
        out,
        mrd_plugin_api::AUDIO,
        NATIVE_AUDIO,
    )
}
