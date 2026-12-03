use crate::runtime::{runtime, RuntimeContext};
use mrd_pipeline_core::{EncodedAccessUnit, VideoCodec};
use mrd_transport_api::{browser::*, webrtc::H264Profile, TransportFuture};
use mrd_transport_webrtc::{Av1RtpSender, H264RtpSender, H264SampleSender, HevcRtpSender};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use tokio::{runtime::Runtime, sync::Mutex};
use tracing::{info, warn};
use webrtc::{
    api::{
        interceptor_registry::register_default_interceptors, media_engine::MediaEngine,
        setting_engine::SettingEngine, APIBuilder,
    },
    data_channel::{data_channel_state::RTCDataChannelState, RTCDataChannel},
    interceptor::registry::Registry,
    peer_connection::{
        configuration::RTCConfiguration, peer_connection_state::RTCPeerConnectionState,
        sdp::session_description::RTCSessionDescription, RTCPeerConnection,
    },
    track::track_local::TrackLocal,
};

const BROWSER_FRAME_TIMING_CHANNEL_LABEL: &str = "mrd-frame-timing";

pub fn open(
    config: BrowserPreviewConfig,
    running: Arc<AtomicBool>,
) -> TransportFuture<'static, Result<BrowserPreviewConnection, String>> {
    Box::pin(async move {
        let runtime = runtime()?;
        runtime.wrap(open_peer(runtime, config, running)).await
    })
}

async fn open_peer(
    runtime: &'static Runtime,
    config: BrowserPreviewConfig,
    running: Arc<AtomicBool>,
) -> Result<BrowserPreviewConnection, String> {
    if config.codec == VideoCodec::Vvc {
        return Err("browser WebRTC preview does not support VVC".to_owned());
    }
    let sender = BrowserPreviewMediaSender::new(
        "video",
        format!("{}-browser-web", config.session_id),
        config.fps,
        config.codec,
        config.h264_profile,
        config.h264_profile_level_id,
        config.bitrate_bps,
    );
    let pc = build_peer_connection().await?;
    let mut peer = PreviewPeer {
        runtime,
        sender: Mutex::new(sender),
        pc,
        channel: None,
    };
    let pc = &peer.pc;

    let session_id = config.session_id.clone();
    pc.on_peer_connection_state_change(Box::new(move |state| {
        let running = running.clone();
        let session_id = session_id.clone();
        Box::pin(async move {
            if matches!(
                state,
                RTCPeerConnectionState::Disconnected
                    | RTCPeerConnectionState::Failed
                    | RTCPeerConnectionState::Closed
            ) {
                warn!(
                    "browser WebRTC preview peer {session_id} changed to {state}; stopping sender"
                );
                running.store(false, Ordering::Relaxed);
            }
        })
    }));

    let rtp_sender = pc
        .add_track(peer.sender.lock().await.track())
        .await
        .map_err(|error| format!("add browser WebRTC video track failed: {error}"))?;
    tokio::spawn(async move { while rtp_sender.read_rtcp().await.is_ok() {} });

    let description = RTCSessionDescription::offer(config.offer_sdp)
        .map_err(|error| format!("build browser WebRTC offer failed: {error}"))?;
    pc.set_remote_description(description)
        .await
        .map_err(|error| format!("set browser WebRTC remote offer failed: {error}"))?;

    match pc
        .create_data_channel(BROWSER_FRAME_TIMING_CHANNEL_LABEL, None)
        .await
    {
        Ok(channel) => {
            let session_id = config.session_id.clone();
            channel.on_open(Box::new(move || {
                let session_id = session_id.clone();
                Box::pin(async move {
                    info!("browser WebRTC preview frame timing data channel open for {session_id}");
                })
            }));
            peer.channel = Some(channel);
        }
        Err(error) => {
            warn!(
                "browser WebRTC preview frame timing data channel unavailable for {}: {error}",
                config.session_id
            );
        }
    }

    let answer = pc
        .create_answer(None)
        .await
        .map_err(|error| format!("create browser WebRTC answer failed: {error}"))?;
    let mut gather_complete = pc.gathering_complete_promise().await;
    pc.set_local_description(answer)
        .await
        .map_err(|error| format!("set browser WebRTC local answer failed: {error}"))?;
    let _ = gather_complete.recv().await;
    let local = pc
        .local_description()
        .await
        .ok_or_else(|| "browser WebRTC local answer is missing".to_owned())?;
    Ok(BrowserPreviewConnection {
        peer: Arc::new(peer),
        answer_sdp: local.sdp,
    })
}

struct PreviewPeer {
    runtime: &'static Runtime,
    sender: Mutex<BrowserPreviewMediaSender>,
    pc: Arc<RTCPeerConnection>,
    channel: Option<Arc<RTCDataChannel>>,
}
impl Drop for PreviewPeer {
    fn drop(&mut self) {
        let pc = self.pc.clone();
        self.runtime.spawn(async move {
            let _ = pc.close().await;
        });
    }
}
impl BrowserPreviewPeer for PreviewPeer {
    fn send_access_unit<'a>(
        &'a self,
        frame: &'a EncodedAccessUnit,
    ) -> TransportFuture<'a, Result<BrowserPreviewMediaSendReport, String>> {
        self.runtime.wrap(async move {
            self.sender
                .lock()
                .await
                .send_access_unit_with_report(frame)
                .await
                .map_err(|e| e.to_string())
        })
    }
    fn send_timing(&self, json: String) -> BrowserPreviewTimingSendResult {
        let Some(channel) = self.channel.clone() else {
            return BrowserPreviewTimingSendResult::NoChannel;
        };
        if channel.ready_state() != RTCDataChannelState::Open {
            return BrowserPreviewTimingSendResult::NotOpen;
        }
        self.runtime.spawn(async move {
            let _ = channel.send_text(json).await;
        });
        BrowserPreviewTimingSendResult::Sent
    }
    fn close(&self) -> TransportFuture<'_, Result<(), String>> {
        self.runtime
            .wrap(async { self.pc.close().await.map_err(|e| e.to_string()) })
    }
}

enum BrowserPreviewMediaSender {
    H264Rtp(H264RtpSender),
    H264Sample(H264SampleSender),
    HevcRtp(HevcRtpSender),
    Av1Rtp(Av1RtpSender),
}

impl BrowserPreviewMediaSender {
    fn new(
        track_id: impl Into<String>,
        stream_id: impl Into<String>,
        fps: u32,
        codec: VideoCodec,
        profile: H264Profile,
        profile_level_id: impl Into<String>,
        bitrate_bps: u32,
    ) -> Self {
        let track_id = track_id.into();
        let stream_id = stream_id.into();
        let profile_level_id = profile_level_id.into();
        match codec {
            VideoCodec::H264 => match track_kind(codec, bitrate_bps) {
                BrowserPreviewTrackKind::Rtp => {
                    Self::H264Rtp(H264RtpSender::new_with_profile_level_id(
                        track_id,
                        stream_id,
                        fps,
                        1200,
                        profile,
                        profile_level_id,
                    ))
                }
                BrowserPreviewTrackKind::Sample => {
                    Self::H264Sample(H264SampleSender::new_with_profile_level_id(
                        track_id,
                        stream_id,
                        fps,
                        profile_level_id,
                    ))
                }
            },
            VideoCodec::Hevc => Self::HevcRtp(HevcRtpSender::new(track_id, stream_id, fps, 1200)),
            VideoCodec::Av1 => Self::Av1Rtp(Av1RtpSender::new(track_id, stream_id, fps, 1200)),
            VideoCodec::Vvc => unreachable!("unsupported preview codec is rejected before setup"),
        }
    }

    fn track(&self) -> Arc<dyn TrackLocal + Send + Sync> {
        match self {
            Self::H264Rtp(sender) => sender.track(),
            Self::H264Sample(sender) => sender.track(),
            Self::HevcRtp(sender) => sender.track(),
            Self::Av1Rtp(sender) => sender.track(),
        }
    }

    async fn send_access_unit_with_report(
        &mut self,
        access_unit: &EncodedAccessUnit,
    ) -> Result<BrowserPreviewMediaSendReport, mrd_transport_webrtc::TransportError> {
        match self {
            Self::H264Rtp(sender) => {
                let report = sender.send_access_unit_with_report(access_unit).await?;
                Ok(BrowserPreviewMediaSendReport {
                    bytes_written: report.bytes_written,
                    rtp_timestamp: Some(report.rtp_timestamp),
                })
            }
            Self::H264Sample(sender) => {
                let report = sender.send_access_unit_with_report(access_unit).await?;
                Ok(BrowserPreviewMediaSendReport {
                    bytes_written: report.bytes_written,
                    rtp_timestamp: None,
                })
            }
            Self::HevcRtp(sender) => {
                let report = sender.send_access_unit_with_report(access_unit).await?;
                Ok(BrowserPreviewMediaSendReport {
                    bytes_written: report.bytes_written,
                    rtp_timestamp: Some(report.rtp_timestamp),
                })
            }
            Self::Av1Rtp(sender) => Ok(BrowserPreviewMediaSendReport {
                bytes_written: sender.send_access_unit(access_unit).await?,
                rtp_timestamp: None,
            }),
        }
    }
}

async fn build_peer_connection() -> Result<Arc<RTCPeerConnection>, String> {
    let mut media_engine = MediaEngine::default();
    media_engine
        .register_default_codecs()
        .map_err(|error| format!("register browser WebRTC codecs failed: {error}"))?;
    let mut interceptor_registry = Registry::new();
    interceptor_registry =
        register_default_interceptors(interceptor_registry, &mut media_engine)
            .map_err(|error| format!("register browser WebRTC interceptors failed: {error}"))?;

    let mut setting_engine = SettingEngine::default();
    setting_engine.set_include_loopback_candidate(true);

    let api = APIBuilder::new()
        .with_media_engine(media_engine)
        .with_interceptor_registry(interceptor_registry)
        .with_setting_engine(setting_engine)
        .build();

    api.new_peer_connection(RTCConfiguration::default())
        .await
        .map(Arc::new)
        .map_err(|error| format!("create browser WebRTC peer connection failed: {error}"))
}
