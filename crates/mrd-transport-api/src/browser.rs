//! Browser preview uses the same signed physical transport as native sessions.
use crate::{backend, webrtc::H264Profile, TransportFuture};
use mrd_kernel::BackendSource;
use mrd_pipeline_core::{EncodedAccessUnit, VideoCodec};
use std::sync::{atomic::AtomicBool, Arc};

pub struct BrowserPreviewConfig {
    pub session_id: String,
    pub offer_sdp: String,
    pub codec: VideoCodec,
    pub fps: u32,
    pub bitrate_bps: u32,
    pub h264_profile: H264Profile,
    pub h264_profile_level_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserPreviewTrackKind {
    Rtp,
    Sample,
}

pub fn track_kind(codec: VideoCodec, bitrate_bps: u32) -> BrowserPreviewTrackKind {
    if codec == VideoCodec::H264 && bitrate_bps > 20_000_000 {
        BrowserPreviewTrackKind::Sample
    } else {
        BrowserPreviewTrackKind::Rtp
    }
}

pub struct BrowserPreviewMediaSendReport {
    pub bytes_written: usize,
    pub rtp_timestamp: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserPreviewTimingSendResult {
    Sent,
    NoChannel,
    NotOpen,
}

pub trait BrowserPreviewPeer: Send + Sync {
    fn send_access_unit<'a>(
        &'a self,
        frame: &'a EncodedAccessUnit,
    ) -> TransportFuture<'a, Result<BrowserPreviewMediaSendReport, String>>;
    fn send_timing(&self, json: String) -> BrowserPreviewTimingSendResult;
    fn close(&self) -> TransportFuture<'_, Result<(), String>>;
}

pub struct BrowserPreviewConnection {
    pub peer: Arc<dyn BrowserPreviewPeer>,
    pub answer_sdp: String,
}

pub type BrowserOpen = fn(
    BrowserPreviewConfig,
    Arc<AtomicBool>,
) -> TransportFuture<'static, Result<BrowserPreviewConnection, String>>;

pub async fn open(
    config: BrowserPreviewConfig,
    running: Arc<AtomicBool>,
) -> Result<BrowserPreviewConnection, String> {
    let table = backend(&BackendSource::Installed)
        .map_err(|error| format!("browser WebRTC backend unavailable: {error:#}"))?;
    (table.browser_open)(config, running).await
}
