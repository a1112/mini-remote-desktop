use super::IpcServer;
use mrd_ipc::{transport::IpcStream, ControlInputEvent, IpcResponse, RemoteSessionRole};
use mrd_proto::SessionId;
use std::collections::HashMap;

/// The accepted connection owns the token. View identifiers supplied by a client cannot end another lease.
#[derive(Default)]
pub(crate) struct DisplayViews {
    next: u64,
    live: HashMap<u64, (SessionId, String)>,
}

impl DisplayViews {
    fn open(&mut self, session: SessionId, surface: String) -> anyhow::Result<u64> {
        anyhow::ensure!(
            self.live.len() < 128 && !surface.is_empty() && surface.len() <= 256,
            "invalid display lease or too many views"
        );
        self.next = self
            .next
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("display lease exhausted"))?;
        self.live.insert(self.next, (session, surface));
        Ok(self.next)
    }
    fn close(&mut self, token: u64) -> Option<(SessionId, String, bool, bool)> {
        let (session, surface) = self.live.remove(&token)?;
        let mut last_surface = true;
        let mut last_view = true;
        for (other_session, other_surface) in self.live.values() {
            if *other_session == session {
                last_view = false;
                if *other_surface == surface {
                    last_surface = false;
                }
            }
        }
        Some((session, surface, last_surface, last_view))
    }
}

impl IpcServer {
    pub(super) async fn watch_display(
        &self,
        mut stream: IpcStream,
        session: SessionId,
        surface: String,
    ) -> anyhow::Result<()> {
        let state = self.app_state.clone();
        if self.management_only
            || !state.security_is_healthy()
            || state.sessions.lock().await.get(&session).is_none()
        {
            return stream
                .send_response(&IpcResponse::Error {
                    code: "E_DISPLAY_VIEW_UNAVAILABLE".into(),
                    message: "Display session unavailable".into(),
                })
                .await;
        }
        let token = match state.display_views.lock().await.open(session, surface) {
            Ok(id) => id,
            Err(error) => {
                return stream
                    .send_response(&IpcResponse::Error {
                        code: "E_DISPLAY_VIEW_LIMIT".into(),
                        message: error.to_string(),
                    })
                    .await
            }
        };
        // Relinquish the Windows accept worker after authentication. Each live task is bounded by the registry.
        tokio::spawn(async move {
            if stream.send_response(&IpcResponse::Ack).await.is_ok() {
                // This is a lease-only connection. EOF also handles process termination.
                let _ = stream.wait_for_lease_end().await;
            }
            let mut views = state.display_views.lock().await;
            if let Some((session, surface, last_surface, last_view)) = views.close(token) {
                if last_surface {
                    crate::handlers::transport::detach_render_surface(
                        &state,
                        session.clone(),
                        surface,
                    )
                    .await;
                }
                if last_view
                    && state
                        .session_authorizations
                        .snapshot(&session)
                        .await
                        .is_some_and(|snapshot| snapshot.role == RemoteSessionRole::Controller)
                {
                    // Use the same grant and route checks as input from the UI.
                    crate::handlers::session::send_control_input(
                        &state,
                        session,
                        ControlInputEvent::ReleaseAll,
                    )
                    .await;
                }
            }
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    #[tokio::test]
    async fn client_eof_detaches_surface_and_preserves_session_for_reattachment() {
        use mrd_application::ports::{SessionLifecycleState, SessionSnapshot};
        use mrd_ipc::transport;
        use std::{sync::Arc, time::Duration};

        let dir = tempfile::tempdir().unwrap();
        let endpoint =
            transport::IpcEndpoint::unix_socket(dir.path().join("owned/s.sock").to_str().unwrap());
        let listener = transport::IpcServer::bind_with_endpoint(endpoint.clone())
            .await
            .unwrap();
        let state = Arc::new(crate::AppState::new());
        let server = IpcServer::new_with_endpoint(state.clone(), endpoint.clone());
        let id = SessionId("live-view".into());
        state.sessions.lock().await.insert(
            id.clone(),
            SessionSnapshot {
                session_id: id.clone(),
                transport: "quic".into(),
                source_device_id: None,
                target_device_id: None,
                local_listen_addr: None,
                local_server_name: None,
                local_cert_der_b64: None,
                remote_listen_addr: None,
                remote_server_name: None,
                remote_cert_der_b64: None,
                lifecycle_state: SessionLifecycleState::Streaming,
                last_error: None,
                sender_active: false,
                receiver_active: true,
            },
        );
        for _ in 0..2 {
            let mut client = transport::IpcClient::connect_with_endpoint(&endpoint)
                .await
                .unwrap();
            let peer = listener.accept().await.unwrap();
            server
                .watch_display(peer, id.clone(), "web-view".into())
                .await
                .unwrap();
            assert!(matches!(
                client.recv_response().await.unwrap(),
                IpcResponse::Ack
            ));
            let attached = crate::handlers::transport::attach_render_surface(
                &state,
                id.clone(),
                "web-view".into(),
                "web".into(),
                None,
                None,
            )
            .await;
            assert!(matches!(
                attached,
                IpcResponse::RenderSurfaceAttached { .. }
            ));
            drop(client);
            tokio::time::timeout(Duration::from_secs(2), async {
                while !state
                    .media_pipelines
                    .lock()
                    .await
                    .snapshot(&id)
                    .attached_surfaces
                    .is_empty()
                {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            assert_eq!(
                state
                    .sessions
                    .lock()
                    .await
                    .get(&id)
                    .unwrap()
                    .lifecycle_state,
                SessionLifecycleState::Streaming
            );
        }
    }
    #[test]
    fn lost_view_detaches_only_its_last_surface_and_releases_only_the_final_view() {
        let mut registry = DisplayViews::default();
        let session = SessionId("session".into());
        let a = registry.open(session.clone(), "one".into()).unwrap();
        let b = registry.open(session.clone(), "one".into()).unwrap();
        let c = registry.open(session.clone(), "two".into()).unwrap();
        assert_eq!(
            registry.close(a),
            Some((session.clone(), "one".into(), false, false))
        );
        assert_eq!(registry.close(a), None);
        assert_eq!(
            registry.close(b),
            Some((session.clone(), "one".into(), true, false))
        );
        assert_eq!(registry.close(c), Some((session, "two".into(), true, true)));
    }
}
