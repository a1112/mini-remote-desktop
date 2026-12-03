//! Shared contracts for the adaptors that own physical transport resources.
pub mod browser;
pub mod quic;
pub mod quic_wire;
pub mod webrtc;
pub mod webrtc_config;
pub mod webrtc_wire;
use mrd_kernel::{BackendSource, CapabilityCache};
use mrd_plugin_api::{CapabilityTable, TRANSPORT};
use quic::{QuicResult, QuinnDatagramEndpoint, QuinnPreparedServer, QuinnServerBootstrap};
use std::{future::Future, pin::Pin};
use webrtc::{PeerConnectionConfig, RtcResult, WebRtcPeer};

pub type TransportFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
pub type QuicConnect = for<'a> fn(
    &'a str,
    &'a QuinnServerBootstrap,
) -> TransportFuture<'a, QuicResult<QuinnDatagramEndpoint>>;
pub type WebRtcOpen =
    fn(PeerConnectionConfig) -> TransportFuture<'static, RtcResult<Box<dyn WebRtcPeer>>>;

#[derive(Clone, Copy)]
pub struct TransportBackend {
    pub quic_prepare: fn() -> QuicResult<QuinnPreparedServer>,
    pub quic_connect: QuicConnect,
    pub webrtc_open: WebRtcOpen,
    pub browser_open: browser::BrowserOpen,
}

// SAFETY: the official transport image and its hosts use the same build epoch.
// The table publishes only owned resources or call-scoped borrows per function.
unsafe impl CapabilityTable for TransportBackend {
    const ID: &'static str = "transport";
    const ROLE: u32 = TRANSPORT;
}

pub fn backend(source: &BackendSource) -> anyhow::Result<TransportBackend> {
    static INSTALLED: CapabilityCache<TransportBackend> =
        CapabilityCache::new(TransportBackend::ID, TRANSPORT);
    match source {
        BackendSource::Installed => INSTALLED.get().copied(),
        _ => source.capability(TransportBackend::ID, TRANSPORT),
    }
}
