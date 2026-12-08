//! Counts chroma samples only on the authorized fixture's receiving endpoint.
use super::*;
use crate::ipc_server::IpcServer;
use mrd_ipc::{IpcRequest, IpcResponse, RemoteSessionSnapshot};
use mrd_pipeline_core::DecodedFrame;
use std::{
    path::PathBuf,
    sync::{Mutex as StdMutex, Weak},
};

#[derive(Debug, Clone, Copy, Default)]
struct Colors {
    red: usize,
    green: usize,
    magenta: usize,
}

struct Observer {
    controller: Weak<AppState>,
    session_id: SessionId,
    last: Colors,
    magenta_total: usize,
    decoded: usize,
}

static OBSERVER: StdMutex<Option<Observer>> = StdMutex::new(None);

pub(super) fn observe(controller: &Arc<AppState>, session_id: &SessionId, frame: &DecodedFrame) {
    let mut guard = OBSERVER.lock().unwrap();
    let Some(obs) = guard.as_mut() else { return };
    if &obs.session_id != session_id || !obs.controller.ptr_eq(&Arc::downgrade(controller)) {
        return;
    }
    let (bytes, pitch) = frame
        .cpu_nv12()
        .expect("fixture requires CPU-readable decoded NV12");
    let mut colors = Colors::default();
    let uv = &bytes[pitch * frame.height..];
    for row in uv.chunks_exact(pitch).take(frame.height / 2) {
        for pair in row[..frame.width].chunks_exact(2) {
            let (u, v) = (pair[0], pair[1]);
            if u < 120 && v > 175 {
                colors.red += 1;
            }
            if u < 95 && v < 105 {
                colors.green += 1;
            }
            if u > 155 && v > 165 {
                colors.magenta += 1;
            }
        }
    }
    obs.last = colors;
    obs.magenta_total += colors.magenta;
    obs.decoded += 1;
}

pub(super) struct Fixture(PathBuf);

impl Fixture {
    pub fn from_env() -> Self {
        Self(
            std::env::var_os("MRD_APPLICATION_SHARE_FIXTURE")
                .expect("use run_application_share_loopback.py with two owned apps")
                .into(),
        )
    }

    pub async fn list_target(&self, target: &Arc<AppState>, role: &str) -> String {
        let pid = std::fs::read_to_string(self.0.join(format!("{role}-ready")))
            .unwrap()
            .parse::<u32>()
            .unwrap();
        let server = IpcServer::new(target.clone());
        // AppKit can finish opening a window before ScreenCaptureKit publishes its process.
        timeout(Duration::from_secs(5), async {
            loop {
                let IpcResponse::LocalCaptureSourceList { sources } = server
                    .handle_embedded(IpcRequest::ListApplicationShareSources)
                    .await
                else {
                    panic!("failed to list sources through the local consent API")
                };
                if let Some(source) = sources.into_iter().find(|s| {
                    s.process_id == pid
                        && s.source_kind == "application"
                        && s.bundle_identifier.as_deref() == Some("org.rdesk.fixture.target")
                }) {
                    return source.id;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("ScreenCaptureKit did not publish the {role} fixture"))
    }

    pub async fn approve(
        &self,
        target: &Arc<AppState>,
        session: &RemoteSessionSnapshot,
        source_id: &str,
    ) {
        let server = IpcServer::new(target.clone());
        let request = |source: &str, created_at_ms| IpcRequest::ApproveApplicationView {
            session_id: session.session_id.clone(),
            expected_policy_revision: session.policy_revision,
            expected_peer_key_id: session.peer_key_id.clone(),
            expected_created_at_ms: created_at_ms,
            source_id: source.into(),
        };
        for (source, created, expected) in [
            (
                source_id,
                session.created_at_ms + 1,
                "E_CONSENT_REQUEST_CHANGED",
            ),
            (
                "macos:display:0x1",
                session.created_at_ms,
                "E_APPLICATION_SOURCE_LOST",
            ),
        ] {
            let result = server.handle_embedded(request(source, created)).await;
            assert!(
                matches!(result, IpcResponse::Error {ref code, ..} if code == expected),
                "{result:?}"
            );
        }
        assert!(target
            .session_authorizations
            .snapshot(&session.session_id)
            .await
            .unwrap()
            .granted_scopes
            .is_empty());
        let result = server
            .handle_embedded(request(source_id, session.created_at_ms))
            .await;
        assert!(
            matches!(result, IpcResponse::ConsentRecorded {ref session}
            if session.granted_scopes == [RemotePermissionScope::ScreenView]),
            "{result:?}"
        );
    }

    pub fn arm(&self, controller: &Arc<AppState>, session_id: &SessionId) {
        *OBSERVER.lock().unwrap() = Some(Observer {
            controller: Arc::downgrade(controller),
            session_id: session_id.clone(),
            last: Colors::default(),
            magenta_total: 0,
            decoded: 0,
        });
    }

    async fn wait_colors(&self, check: impl Fn(Colors) -> bool) -> Colors {
        let end = Instant::now() + Duration::from_secs(8);
        loop {
            let colors = OBSERVER.lock().unwrap().as_ref().unwrap().last;
            if check(colors) {
                return colors;
            }
            assert!(
                Instant::now() < end,
                "expected fixture colors; last decoded {colors:?}"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    fn signal(&self, name: &str) {
        std::fs::write(self.0.join(name), b"1").unwrap();
    }

    async fn wait_for(&self, name: &str) {
        timeout(Duration::from_secs(6), async {
            while !self.0.join(name).exists() {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for fixture signal {name}"));
    }

    pub async fn verify(
        &self,
        target: &Arc<AppState>,
        controller: &Arc<AppState>,
        id: &SessionId,
        source_id: &str,
        requested_codec: &str,
    ) {
        let before = self.wait_colors(|c| c.red > 100 && c.green == 0).await;
        assert!(accept_lan_capture_sources_request(target, id, true, None)
            .await
            .is_err());
        // Losing a display projection must never widen the durable-in-session consent.
        target.capture_sources.lock().await.remove(id);
        assert_eq!(
            selected_capture_source_id(target, id).await.unwrap(),
            source_id
        );
        assert!(
            accept_lan_capture_source_select(target, id, "macos:display:0x1")
                .await
                .is_err()
        );
        assert!(target
            .session_authorizations
            .acquire_scope_lease(id, RemotePermissionScope::InputKeyboard)
            .await
            .is_none());
        assert!(target
            .session_authorizations
            .acquire_scope_lease(id, RemotePermissionScope::InputPointer)
            .await
            .is_none());
        // Exercise the real sender while WindowServer confirms an unrelated process covers the red window.
        self.signal("overlap");
        self.wait_for("overlap-visible").await;
        self.signal("add-window");
        let after = self
            .wait_colors(|c| c.red >= before.red * 9 / 10 && c.green > before.red / 2)
            .await;
        let decoded = controller.probes.lock().await.snapshot(id);
        let negotiation = target
            .media_profiles
            .lock()
            .await
            .get(id)
            .expect("recorded negotiation");
        if requested_codec != "auto" {
            assert_eq!(negotiation.requested.codec, requested_codec);
        }
        let selected = negotiation.selected;
        assert_eq!(
            selected.codec, negotiation.requested.codec,
            "unexpected codec fallback"
        );
        assert_eq!(
            decoded.media_probe_format.as_deref(),
            Some(decoded_video_probe_format(&selected.codec).as_str())
        );
        let sender = target.media_pipelines.lock().await.snapshot(id);
        let receiver = controller.media_pipelines.lock().await.snapshot(id);
        self.signal("quit-target");
        let start = Instant::now();
        let reason = timeout(Duration::from_secs(6), async {
            loop {
                if let Some(failure) = target
                    .session_authorizations
                    .snapshot(id)
                    .await
                    .unwrap()
                    .failure
                {
                    assert_eq!(failure.code, mrd_ipc::RemoteReasonCode::CaptureSourceLost);
                    break failure.message;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("application exit must terminate the sender");
        assert!(reason.contains("application sharing stopped"), "{reason}");
        let stop_ms = start.elapsed().as_millis();
        self.signal("restart-target");
        self.wait_for("relaunch-ready").await;
        assert_ne!(
            self.list_target(target, "relaunch").await,
            source_id,
            "new process needs a fresh source selection"
        );
        let open = crate::capture_source::create_frame_capture(&target.backends, source_id);
        assert!(open.is_err(), "a terminated process instance cannot reopen");
        tokio::time::sleep(Duration::from_millis(250)).await;
        let count = OBSERVER.lock().unwrap().as_ref().unwrap().decoded;
        tokio::time::sleep(Duration::from_millis(650)).await;
        let result = OBSERVER.lock().unwrap().take().unwrap();
        assert_eq!(
            count, result.decoded,
            "frames continued after the selected app exited"
        );
        assert_eq!(
            result.magenta_total, 0,
            "decoded pixels from the excluded application"
        );
        println!(
            "MRD_APPLICATION_SHARE_RESULT {}",
            serde_json::json!({
                "route":"lan_quic", "scope":"screen.view", "requested_codec":requested_codec,
                "codec":selected.codec, "decoded_format":decoded.media_probe_format,
                "active_encoder":sender.active_encoder, "active_decoder":receiver.active_decoder,
                "width":decoded.media_probe_width, "height":decoded.media_probe_height,
                "first_red_uv":before.red, "covered_red_uv":after.red, "new_green_uv":after.green,
                "excluded_magenta_uv_all_frames":result.magenta_total, "decoded":result.decoded,
                "relaunched_same_bundle":true, "previous_source_rejected":true,
                "stop_observed_ms":stop_ms, "frames_after_stop_grace":result.decoded-count, "reason":reason,
            })
        );
    }
}
