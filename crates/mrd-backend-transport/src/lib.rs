//! Built-in QUIC and WebRTC capability image.
mod browser;
mod quic;
mod runtime;
mod webrtc;
use mrd_plugin_api::publish_capability;
use mrd_transport_api::TransportBackend;
use std::ffi::c_void;

const TABLE: TransportBackend = TransportBackend {
    quic_prepare: quic::prepare,
    quic_connect: quic::connect,
    webrtc_open: webrtc::open,
    browser_open: browser::open,
};

/// # Safety
/// See mrd_plugin_api::publish_capability for the caller's buffer requirements.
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
        mrd_plugin_api::TRANSPORT,
        TABLE,
    )
}
