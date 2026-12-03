//! Host-side WebRTC peer. Physical ICE, DTLS, RTP and data channels live in the backend.
pub use crate::webrtc_config::*;
pub use crate::webrtc_wire::*;
use crate::{backend, TransportFuture};
use bytes::Bytes;
use mrd_kernel::BackendSource;
use mrd_pipeline_core::EncodedAccessUnit;
use std::fmt;

pub type RtcResult<T> = Result<T, TransportError>;
pub trait WebRtcPeer: Send + Sync {
    fn create_offer<'a>(&'a self) -> TransportFuture<'a, RtcResult<SessionDescription>>;
    fn accept_offer<'a>(
        &'a self,
        offer: SessionDescription,
    ) -> TransportFuture<'a, RtcResult<SessionDescription>>;
    fn accept_answer<'a>(
        &'a self,
        answer: SessionDescription,
    ) -> TransportFuture<'a, RtcResult<()>>;
    fn next_local_candidate<'a>(&'a self) -> TransportFuture<'a, Option<IceCandidate>>;
    fn add_ice_candidate<'a>(
        &'a self,
        candidate: IceCandidate,
    ) -> TransportFuture<'a, RtcResult<()>>;
    fn wait_connected<'a>(&'a self) -> TransportFuture<'a, RtcResult<()>>;
    fn wait_terminated<'a>(&'a self) -> TransportFuture<'a, RtcResult<()>>;
    fn send_h264_access_unit<'a>(
        &'a self,
        access_unit: &'a EncodedAccessUnit,
    ) -> TransportFuture<'a, RtcResult<usize>>;
    fn next_h264_access_unit<'a>(&'a self) -> TransportFuture<'a, Option<EncodedAccessUnit>>;
    fn take_completed_video_drops(&self) -> u64;
    fn send_control<'a>(
        &'a self,
        lane: ControlLane,
        payload: &'a [u8],
    ) -> TransportFuture<'a, RtcResult<usize>>;
    fn next_control<'a>(&'a self, lane: ControlLane) -> TransportFuture<'a, Option<Bytes>>;
    fn control_channels<'a>(&'a self) -> TransportFuture<'a, ControlChannels>;
    fn selected_candidate_pair_stats<'a>(
        &'a self,
    ) -> TransportFuture<'a, Option<SelectedCandidatePairStats>>;
    fn create_restart_offer<'a>(
        &'a self,
        generation: u64,
        ice_servers: Vec<IceServerConfig>,
    ) -> TransportFuture<'a, RtcResult<SessionDescription>>;
    fn accept_restart_offer<'a>(
        &'a self,
        generation: u64,
        ice_servers: Vec<IceServerConfig>,
        offer: SessionDescription,
    ) -> TransportFuture<'a, RtcResult<SessionDescription>>;
    fn accept_restart_answer<'a>(
        &'a self,
        generation: u64,
        answer: SessionDescription,
    ) -> TransportFuture<'a, RtcResult<()>>;
    fn next_restart_candidate_optional<'a>(
        &'a self,
        generation: u64,
    ) -> TransportFuture<'a, RtcResult<Option<IceCandidate>>>;
    fn add_restart_candidate<'a>(
        &'a self,
        generation: u64,
        candidate: IceCandidate,
    ) -> TransportFuture<'a, RtcResult<()>>;
    fn validate_pending_restart<'a>(
        &'a self,
        generation: u64,
    ) -> TransportFuture<'a, RtcResult<RestartRouteEvidence>>;
    fn commit_restart<'a>(
        &'a self,
        generation: u64,
        evidence: RestartRouteEvidence,
    ) -> TransportFuture<'a, RtcResult<()>>;
    fn current_generation<'a>(&'a self) -> TransportFuture<'a, u64>;
    fn pending_restart_generation<'a>(&'a self) -> TransportFuture<'a, Option<u64>>;
    fn abort_restart(&self, generation: u64, route_token: &RestartRouteToken) -> RtcResult<bool>;
    fn terminate_now(&self) -> ();
    fn close<'a>(&'a self) -> TransportFuture<'a, RtcResult<()>>;
}

pub struct WebRtcPeerConnection(Box<dyn WebRtcPeer>);
impl fmt::Debug for WebRtcPeerConnection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebRtcPeerConnection")
            .finish_non_exhaustive()
    }
}
impl WebRtcPeerConnection {
    pub async fn new(config: PeerConnectionConfig) -> RtcResult<Self> {
        Self::new_with(&BackendSource::Installed, config).await
    }
    pub async fn new_with(source: &BackendSource, config: PeerConnectionConfig) -> RtcResult<Self> {
        let backend = backend(source).map_err(|error| {
            TransportError::Message(format!("WebRTC backend unavailable: {error:#}"))
        })?;
        (backend.webrtc_open)(config).await.map(Self)
    }
    pub async fn create_offer(&self) -> RtcResult<SessionDescription> {
        self.0.create_offer().await
    }

    pub async fn accept_offer(&self, offer: SessionDescription) -> RtcResult<SessionDescription> {
        self.0.accept_offer(offer).await
    }

    pub async fn accept_answer(&self, answer: SessionDescription) -> RtcResult<()> {
        self.0.accept_answer(answer).await
    }

    pub async fn next_local_candidate(&self) -> Option<IceCandidate> {
        self.0.next_local_candidate().await
    }

    pub async fn add_ice_candidate(&self, candidate: IceCandidate) -> RtcResult<()> {
        self.0.add_ice_candidate(candidate).await
    }

    pub async fn wait_connected(&self) -> RtcResult<()> {
        self.0.wait_connected().await
    }

    pub async fn wait_terminated(&self) -> RtcResult<()> {
        self.0.wait_terminated().await
    }

    pub async fn send_h264_access_unit(&self, access_unit: &EncodedAccessUnit) -> RtcResult<usize> {
        self.0.send_h264_access_unit(access_unit).await
    }

    pub async fn next_h264_access_unit(&self) -> Option<EncodedAccessUnit> {
        self.0.next_h264_access_unit().await
    }

    pub fn take_completed_video_drops(&self) -> u64 {
        self.0.take_completed_video_drops()
    }

    pub async fn send_control(&self, lane: ControlLane, payload: &[u8]) -> RtcResult<usize> {
        self.0.send_control(lane, payload).await
    }

    pub async fn next_control(&self, lane: ControlLane) -> Option<Bytes> {
        self.0.next_control(lane).await
    }

    pub async fn control_channels(&self) -> ControlChannels {
        self.0.control_channels().await
    }

    pub async fn selected_candidate_pair_stats(&self) -> Option<SelectedCandidatePairStats> {
        self.0.selected_candidate_pair_stats().await
    }

    pub async fn create_restart_offer(
        &self,
        generation: u64,
        ice_servers: Vec<IceServerConfig>,
    ) -> RtcResult<SessionDescription> {
        self.0.create_restart_offer(generation, ice_servers).await
    }

    pub async fn accept_restart_offer(
        &self,
        generation: u64,
        ice_servers: Vec<IceServerConfig>,
        offer: SessionDescription,
    ) -> RtcResult<SessionDescription> {
        self.0
            .accept_restart_offer(generation, ice_servers, offer)
            .await
    }

    pub async fn accept_restart_answer(
        &self,
        generation: u64,
        answer: SessionDescription,
    ) -> RtcResult<()> {
        self.0.accept_restart_answer(generation, answer).await
    }

    pub async fn next_restart_candidate_optional(
        &self,
        generation: u64,
    ) -> RtcResult<Option<IceCandidate>> {
        self.0.next_restart_candidate_optional(generation).await
    }

    pub async fn add_restart_candidate(
        &self,
        generation: u64,
        candidate: IceCandidate,
    ) -> RtcResult<()> {
        self.0.add_restart_candidate(generation, candidate).await
    }

    pub async fn validate_pending_restart(
        &self,
        generation: u64,
    ) -> RtcResult<RestartRouteEvidence> {
        self.0.validate_pending_restart(generation).await
    }

    pub async fn commit_restart(
        &self,
        generation: u64,
        evidence: RestartRouteEvidence,
    ) -> RtcResult<()> {
        self.0.commit_restart(generation, evidence).await
    }

    pub async fn current_generation(&self) -> u64 {
        self.0.current_generation().await
    }

    pub async fn pending_restart_generation(&self) -> Option<u64> {
        self.0.pending_restart_generation().await
    }

    pub fn abort_restart(
        &self,
        generation: u64,
        route_token: &RestartRouteToken,
    ) -> RtcResult<bool> {
        self.0.abort_restart(generation, route_token)
    }

    pub fn terminate_now(&self) -> () {
        self.0.terminate_now()
    }

    pub async fn close(&self) -> RtcResult<()> {
        self.0.close().await
    }
}
