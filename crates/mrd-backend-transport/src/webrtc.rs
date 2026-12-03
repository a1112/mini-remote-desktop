use crate::runtime::{runtime, RuntimeContext};
use bytes::Bytes;
use mrd_pipeline_core::EncodedAccessUnit;
use mrd_transport_api::{webrtc::*, TransportFuture};
use tokio::runtime::Runtime;

pub fn open(
    config: PeerConnectionConfig,
) -> TransportFuture<'static, RtcResult<Box<dyn WebRtcPeer>>> {
    Box::pin(async move {
        let runtime = runtime().map_err(TransportError::Message)?;
        let inner = runtime
            .wrap(mrd_transport_webrtc::WebRtcPeerConnection::new(config))
            .await?;
        Ok(Box::new(Peer { runtime, inner }) as Box<dyn WebRtcPeer>)
    })
}
struct Peer {
    runtime: &'static Runtime,
    inner: mrd_transport_webrtc::WebRtcPeerConnection,
}
impl Drop for Peer {
    fn drop(&mut self) {
        self.runtime.run(|| self.inner.terminate_now());
    }
}
impl WebRtcPeer for Peer {
    fn create_offer<'a>(&'a self) -> TransportFuture<'a, RtcResult<SessionDescription>> {
        self.runtime.wrap(self.inner.create_offer())
    }

    fn accept_offer<'a>(
        &'a self,
        offer: SessionDescription,
    ) -> TransportFuture<'a, RtcResult<SessionDescription>> {
        self.runtime.wrap(self.inner.accept_offer(offer))
    }

    fn accept_answer<'a>(
        &'a self,
        answer: SessionDescription,
    ) -> TransportFuture<'a, RtcResult<()>> {
        self.runtime.wrap(self.inner.accept_answer(answer))
    }

    fn next_local_candidate<'a>(&'a self) -> TransportFuture<'a, Option<IceCandidate>> {
        self.runtime.wrap(self.inner.next_local_candidate())
    }

    fn add_ice_candidate<'a>(
        &'a self,
        candidate: IceCandidate,
    ) -> TransportFuture<'a, RtcResult<()>> {
        self.runtime.wrap(self.inner.add_ice_candidate(candidate))
    }

    fn wait_connected<'a>(&'a self) -> TransportFuture<'a, RtcResult<()>> {
        self.runtime.wrap(self.inner.wait_connected())
    }

    fn wait_terminated<'a>(&'a self) -> TransportFuture<'a, RtcResult<()>> {
        self.runtime.wrap(self.inner.wait_terminated())
    }

    fn send_h264_access_unit<'a>(
        &'a self,
        access_unit: &'a EncodedAccessUnit,
    ) -> TransportFuture<'a, RtcResult<usize>> {
        self.runtime
            .wrap(self.inner.send_h264_access_unit(access_unit))
    }

    fn next_h264_access_unit<'a>(&'a self) -> TransportFuture<'a, Option<EncodedAccessUnit>> {
        self.runtime.wrap(self.inner.next_h264_access_unit())
    }

    fn take_completed_video_drops(&self) -> u64 {
        self.runtime.run(|| self.inner.take_completed_video_drops())
    }

    fn send_control<'a>(
        &'a self,
        lane: ControlLane,
        payload: &'a [u8],
    ) -> TransportFuture<'a, RtcResult<usize>> {
        self.runtime.wrap(self.inner.send_control(lane, payload))
    }

    fn next_control<'a>(&'a self, lane: ControlLane) -> TransportFuture<'a, Option<Bytes>> {
        self.runtime.wrap(self.inner.next_control(lane))
    }

    fn control_channels<'a>(&'a self) -> TransportFuture<'a, ControlChannels> {
        self.runtime.wrap(self.inner.control_channels())
    }

    fn selected_candidate_pair_stats<'a>(
        &'a self,
    ) -> TransportFuture<'a, Option<SelectedCandidatePairStats>> {
        self.runtime
            .wrap(self.inner.selected_candidate_pair_stats())
    }

    fn create_restart_offer<'a>(
        &'a self,
        generation: u64,
        ice_servers: Vec<IceServerConfig>,
    ) -> TransportFuture<'a, RtcResult<SessionDescription>> {
        self.runtime
            .wrap(self.inner.create_restart_offer(generation, ice_servers))
    }

    fn accept_restart_offer<'a>(
        &'a self,
        generation: u64,
        ice_servers: Vec<IceServerConfig>,
        offer: SessionDescription,
    ) -> TransportFuture<'a, RtcResult<SessionDescription>> {
        self.runtime.wrap(
            self.inner
                .accept_restart_offer(generation, ice_servers, offer),
        )
    }

    fn accept_restart_answer<'a>(
        &'a self,
        generation: u64,
        answer: SessionDescription,
    ) -> TransportFuture<'a, RtcResult<()>> {
        self.runtime
            .wrap(self.inner.accept_restart_answer(generation, answer))
    }

    fn next_restart_candidate_optional<'a>(
        &'a self,
        generation: u64,
    ) -> TransportFuture<'a, RtcResult<Option<IceCandidate>>> {
        self.runtime
            .wrap(self.inner.next_restart_candidate_optional(generation))
    }

    fn add_restart_candidate<'a>(
        &'a self,
        generation: u64,
        candidate: IceCandidate,
    ) -> TransportFuture<'a, RtcResult<()>> {
        self.runtime
            .wrap(self.inner.add_restart_candidate(generation, candidate))
    }

    fn validate_pending_restart<'a>(
        &'a self,
        generation: u64,
    ) -> TransportFuture<'a, RtcResult<RestartRouteEvidence>> {
        self.runtime
            .wrap(self.inner.validate_pending_restart(generation))
    }

    fn commit_restart<'a>(
        &'a self,
        generation: u64,
        evidence: RestartRouteEvidence,
    ) -> TransportFuture<'a, RtcResult<()>> {
        self.runtime
            .wrap(self.inner.commit_restart(generation, evidence))
    }

    fn current_generation<'a>(&'a self) -> TransportFuture<'a, u64> {
        self.runtime.wrap(self.inner.current_generation())
    }

    fn pending_restart_generation<'a>(&'a self) -> TransportFuture<'a, Option<u64>> {
        self.runtime.wrap(self.inner.pending_restart_generation())
    }

    fn abort_restart(&self, generation: u64, route_token: &RestartRouteToken) -> RtcResult<bool> {
        self.runtime
            .run(|| self.inner.abort_restart(generation, route_token))
    }

    fn terminate_now(&self) -> () {
        self.runtime.run(|| self.inner.terminate_now())
    }

    fn close<'a>(&'a self) -> TransportFuture<'a, RtcResult<()>> {
        self.runtime.wrap(self.inner.close())
    }
}
