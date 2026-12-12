use super::*;
use crate::{
    ipc_server::IpcServer,
    relay::{
        self, RelayAccessContext, RelayAccessProvider, RelayConnectionHealth,
        RelayFailoverCoordinator, RelayInputBarrier, RelayMigrationAttempt, RelayMigrationCommit,
        RelayMigrationExecutor, RelayMigrationFailure, RelayMigrationFailureCode,
        RelayRecoveryOutcome, ServiceRelayInputBarrier, SystemRelayClock, VerifiedRelayAccess,
    },
    session_authorization::{VerifiedIncomingAuthorizationRequest, VerifiedSessionGrant},
    transports::webrtc::ServiceWebRtcTransportHost,
    wan_session::{
        model::{
            GrantBinding, RelayAccessBinding, RelayRouteProof, WanSessionEvent, WanSessionIdentity,
            WanSessionState,
        },
        webrtc::GenerationZeroWebRtcHost,
    },
};
use base64::{engine::general_purpose::STANDARD, Engine};
use ed25519_dalek::{Signer, SigningKey};
use mrd_input::{InputButton, InputError, InputEvent, InputInjector, InputKey};
use mrd_ipc::{
    ConsentDecision, ConsentResponse, ControlInputButton, ControlInputKey, IpcRequest, IpcResponse,
    RemoteAccessMode,
};
use mrd_relay_control::{
    RelayDirectoryCandidate, RelayDirectoryEndpoint, RelayDirectoryPayload,
    RelayDirectoryTransport, RelayReservation, SignedRelayDirectory,
    RELAY_DIRECTORY_FORMAT_VERSION,
};
use mrd_signal_proto::{WanPermissionScopeV3, WanRoutePolicyV3};
use mrd_transport_api::webrtc::{PeerConnectionConfig, PeerConnectionRole};
use std::{
    collections::BTreeMap,
    net::{Ipv4Addr, SocketAddr},
    sync::Mutex as StdMutex,
};
use tokio::net::UdpSocket;
use webrtc::{
    turn::{
        auth::{generate_long_term_credentials, LongTermAuthHandler},
        relay::relay_static::RelayAddressGeneratorStatic,
        server::{
            config::{ConnConfig, ServerConfig},
            Server,
        },
    },
    util::vnet::net::Net,
};

struct LocalTurnDirectory {
    addr: SocketAddr,
    username: String,
    password: String,
}

impl LocalTurnDirectory {
    async fn start() -> (Arc<Self>, Server) {
        const TEST_SECRET: &str = "isolated-wan-control-test";
        let socket = Arc::new(UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap());
        let addr = socket.local_addr().unwrap();
        let (username, password) =
            generate_long_term_credentials(TEST_SECRET, Duration::from_secs(120)).unwrap();
        let server = Server::new(ServerConfig {
            conn_configs: vec![ConnConfig {
                conn: socket,
                relay_addr_generator: Box::new(RelayAddressGeneratorStatic {
                    relay_address: Ipv4Addr::LOCALHOST.into(),
                    address: Ipv4Addr::LOCALHOST.to_string(),
                    net: Arc::new(Net::new(None)),
                }),
            }],
            realm: "mrd-control.test".into(),
            auth_handler: Arc::new(LongTermAuthHandler::new(TEST_SECRET.into())),
            channel_bind_timeout: Duration::from_secs(30),
            alloc_close_notify: None,
        })
        .await
        .unwrap();
        (
            Arc::new(Self {
                addr,
                username,
                password,
            }),
            server,
        )
    }

    fn access(
        &self,
        context: &RelayAccessContext,
    ) -> Result<Arc<VerifiedRelayAccess>, relay::RelayClientError> {
        let generation = context.generation().unwrap() + u64::from(context.is_refresh());
        let directory_id = format!("directory-{generation}");
        let now = now_ms();
        let url = format!("turn:{}?transport=udp", self.addr);
        let payload = RelayDirectoryPayload {
            format_version: RELAY_DIRECTORY_FORMAT_VERSION,
            directory_id: directory_id.clone(),
            policy_revision: context.policy_revision,
            issued_at_ms: now - 1_000,
            expires_at_ms: now + 45_000,
            session_id: context.session_id.clone(),
            intended_peer_digest: context.intended_peer_digest().to_owned(),
            candidates: vec![RelayDirectoryCandidate {
                node_id: "loopback-turn".into(),
                region: "local".into(),
                failure_domain: "loopback-domain".into(),
                endpoints: vec![RelayDirectoryEndpoint {
                    transport: RelayDirectoryTransport::Udp,
                    host: self.addr.ip().to_string(),
                    port: self.addr.port(),
                }],
                capabilities: 1,
                load_class: 1,
                selection_reason: "preferred-region".into(),
                reservation: RelayReservation {
                    reservation_id: "loopback-reservation".into(),
                    expires_at_ms: now + 45_000,
                },
            }],
        };
        let key = SigningKey::from_bytes(&[0x42; 32]);
        let directory = SignedRelayDirectory {
            signature_b64: STANDARD.encode(
                key.sign(&payload.canonical_signing_bytes().unwrap())
                    .to_bytes(),
            ),
            payload,
            signing_key_id: "local-turn-key".into(),
        };
        let bytes = serde_json::to_vec(&serde_json::json!({
            "generation": generation,
            "directory_id": directory_id,
            "relay_url_digest": hex(&relay::urls_digest(std::slice::from_ref(&url))),
            "directory": directory,
            "credentials": [{
                "node_id": "loopback-turn",
                "urls": [url],
                "username": self.username,
                "credential": self.password,
                "expires_at_unix_seconds": (now / 1000) + 60,
            }],
        }))
        .unwrap();
        let keys = BTreeMap::from([(
            "local-turn-key".into(),
            key.verifying_key().to_bytes().to_vec(),
        )]);
        relay::verify_relay_access_response(context, &keys, &bytes, now).map(Arc::new)
    }
}

#[async_trait]
impl RelayAccessProvider for LocalTurnDirectory {
    async fn refresh_access(
        &self,
        context: &RelayAccessContext,
    ) -> Result<Arc<VerifiedRelayAccess>, relay::RelayClientError> {
        self.access(context)
    }
}

/// The test negotiates both physical peers explicitly, then publishes their real host commit
/// through the ordinary failover coordinator and input barrier.
struct LocallyNegotiatedReplacement(Arc<ServiceWebRtcTransportHost>);

#[async_trait]
impl RelayMigrationExecutor for LocallyNegotiatedReplacement {
    async fn migrate(
        &self,
        attempt: &RelayMigrationAttempt,
    ) -> Result<RelayMigrationCommit, RelayMigrationFailure> {
        let failed =
            || RelayMigrationFailure::retryable(RelayMigrationFailureCode::TransportUnavailable);
        let mux: Arc<dyn TransportMuxPort> = self
            .0
            .transport_mux(attempt.session_id())
            .await
            .map_err(|_| failed())?;
        let _route = self
            .0
            .lock_verified_control_mux(
                attempt.session_id(),
                attempt.generation(),
                TransportRouteKind::WebRtcRelay,
                &mux,
            )
            .await
            .map_err(|_| failed())?;
        Ok(RelayMigrationCommit::for_attempt(attempt, mux))
    }

    async fn discard_loser(&self, _: &SessionId, _: u64) {
        panic!("the isolated replacement should retain ownership");
    }

    async fn close_all(&self, session_id: &SessionId) {
        let _ = self.0.close_session(session_id).await;
    }
}

struct RecordedInput(Arc<StdMutex<Vec<InputEvent>>>);

impl InputInjector for RecordedInput {
    fn is_available(&self) -> bool {
        true
    }

    fn inject(&mut self, event: &InputEvent) -> Result<(), InputError> {
        self.0.lock().unwrap().push(*event);
        Ok(())
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

async fn install_authorization(
    app: &Arc<AppState>,
    role: WanSessionRole,
    identity: &WanSessionIdentity,
    peer_public_key: &[u8],
    expires_at_ms: u64,
) {
    let session_id = identity.session_id();
    let (peer_device_id, peer_key_id) = match role {
        WanSessionRole::Controller => (
            identity.target_device_id(),
            identity.target_key_fingerprint().unwrap(),
        ),
        WanSessionRole::Target => (
            identity.controller_device_id(),
            identity.controller_key_fingerprint(),
        ),
    };
    let scopes = vec![
        RemotePermissionScope::ScreenView,
        RemotePermissionScope::InputKeyboard,
        RemotePermissionScope::InputPointer,
    ];
    let now = now_ms();
    let request = VerifiedIncomingAuthorizationRequest {
        session_id: session_id.clone(),
        peer_device_id: peer_device_id.clone(),
        peer_key_id: peer_key_id.to_owned(),
        peer_key_epoch: 1,
        access_mode: RemoteAccessMode::Attended,
        requested_scopes: scopes.clone(),
        peer_permission_ceiling: scopes.clone(),
        machine_permission_ceiling: scopes.clone(),
        runtime_capabilities: scopes.clone(),
        transport_kind: "webrtc_relay".into(),
        request_nonce: [0x38; 16],
        created_at_ms: now,
        expires_at_ms,
    };
    let registry = &app.session_authorizations;
    match role {
        WanSessionRole::Controller => {
            registry.begin_outgoing(request).await.unwrap();
        }
        WanSessionRole::Target => {
            let pending = registry.begin_verified_incoming(request).await.unwrap();
            assert_eq!(
                pending.authorization_state,
                RemoteAuthorizationState::AwaitingLocalConsent
            );
            registry
                .respond_to_consent(
                    ConsentResponse {
                        session_id: session_id.clone(),
                        decision: ConsentDecision::Approve,
                        approved_scopes: scopes.clone(),
                        expected_policy_revision: pending.policy_revision,
                    },
                    now,
                )
                .await
                .unwrap();
        }
    }
    registry
        .bind_authenticated_peer_key(session_id, peer_public_key, now)
        .await
        .unwrap();
    registry
        .install_verified_grant(
            VerifiedSessionGrant {
                session_id: session_id.clone(),
                grant_id: format!("sha256:{}", hex(&[0x52; 32])),
                granted_scopes: scopes,
                issued_at_ms: now,
                expires_at_ms,
                policy_revision: 1,
                route_constraint: "webrtc_relay".into(),
                transport_fingerprint_sha256: [0x63; 32],
            },
            now,
        )
        .await
        .unwrap();
    registry.mark_streaming(session_id, now).await.unwrap();
}

fn direct_authority(
    identity: &WanSessionIdentity,
    role: WanSessionRole,
    access: &VerifiedRelayAccess,
    expires_at_ms: u64,
) -> WanMediaAuthority {
    let route = access.route_evidence("loopback-turn", 0).unwrap();
    let binding = RelayAccessBinding::generation_zero(
        1,
        route.directory_id().to_owned(),
        route.node_id().to_owned(),
        hex(route.urls_digest()),
    )
    .unwrap();
    let request_commitment = "4".repeat(64);
    let grant = GrantBinding::new(
        request_commitment.clone(),
        vec![
            WanPermissionScopeV3::InputKeyboard,
            WanPermissionScopeV3::InputPointer,
            WanPermissionScopeV3::ScreenView,
        ],
        1,
        expires_at_ms,
        expires_at_ms,
        WanRoutePolicyV3::DirectFirst,
    )
    .unwrap()
    .with_grant_commitment(hex(&[0x52; 32]))
    .unwrap();
    let proof = RelayRouteProof::from_verified_policy(
        &binding,
        WanRoutePolicyV3::DirectFirst,
        false,
        false,
    )
    .unwrap();
    let mut state = WanSessionState::new(role, identity.clone());
    for event in [
        WanSessionEvent::BackendBound { request_commitment },
        WanSessionEvent::AwaitingConsent {
            intent_commitment: "5".repeat(64),
        },
        WanSessionEvent::Granted(grant),
        WanSessionEvent::AccessBound(binding),
        WanSessionEvent::Negotiating,
        WanSessionEvent::RelayVerified(proof),
    ] {
        state.apply(event, now_ms()).unwrap();
    }
    WanMediaAuthority::from_relay_verified(&state).unwrap()
}

async fn assert_frame_denied(
    binding: &WanControlMuxBinding,
    request: SignedControlEnvelopeV2,
    reason: RemoteReasonCode,
) {
    let lane = TransportLane::ControlReliable;
    assert_eq!(
        binding
            .mux
            .send(TransportEnvelope {
                session_id: request.payload.session_id.clone(),
                lane,
                sequence: request.payload.sequence,
                payload: serde_json::to_vec(&request).unwrap(),
                video: None,
            })
            .await
            .unwrap(),
        TransportSendOutcome::Enqueued
    );
    let response = tokio::time::timeout(Duration::from_secs(2), binding.mux.recv(lane))
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let ack: SignedWanControlAck = serde_json::from_slice(&response.payload).unwrap();
    assert_eq!(
        ack.payload.request_commitment,
        control_request_commitment(
            &request,
            &control_signing_bytes(&request.payload, 1).unwrap(),
        )
    );
    assert!(!ack.payload.accepted);
    assert_eq!(ack.payload.reason, Some(reason));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_wan_input_follows_verified_turn_replacement() {
    tokio::time::timeout(
        Duration::from_secs(30),
        exercise_verified_turn_replacement(),
    )
    .await
    .expect("local TURN migration and input deadline");
}

async fn exercise_verified_turn_replacement() {
    let (directory, turn) = LocalTurnDirectory::start().await;
    let controller = Arc::new(AppState::new());
    let target = Arc::new(AppState::new());
    let session_id = SessionId("local-wan-input".into());
    let controller_id = DeviceId("controller-local".into());
    let target_id = DeviceId("target-local".into());
    let expires_at_ms = now_ms() + 60_000;
    let identity = WanSessionIdentity::new(
        session_id.clone(),
        controller_id.clone(),
        target_id.clone(),
        controller
            .device_identities
            .machine_key_id()
            .unwrap()
            .to_owned(),
        target
            .device_identities
            .machine_key_id()
            .unwrap()
            .to_owned(),
        expires_at_ms,
    )
    .unwrap();
    let left_context =
        RelayAccessContext::for_generation(&session_id.0, 1, &target_id.0, 0).unwrap();
    let right_context =
        RelayAccessContext::for_generation(&session_id.0, 1, &controller_id.0, 0).unwrap();
    let left_access = directory.access(&left_context).unwrap();
    let right_access = directory.access(&right_context).unwrap();
    let left_host = &controller.webrtc_host;
    let right_host = &target.webrtc_host;
    for (host, access, role) in [
        (left_host, &left_access, PeerConnectionRole::Offerer),
        (right_host, &right_access, PeerConnectionRole::Answerer),
    ] {
        let config = access
            .credentials_for("loopback-turn")
            .unwrap()
            .apply_direct_first(PeerConnectionConfig {
                role,
                include_loopback_candidates: true,
                ..PeerConnectionConfig::default()
            });
        host.open_generation_zero(&session_id, config)
            .await
            .unwrap();
    }
    let offer = left_host.create_offer(&session_id).await.unwrap();
    let answer = right_host.accept_offer(&session_id, offer).await.unwrap();
    left_host.accept_answer(&session_id, answer).await.unwrap();
    for (from, to) in [(left_host, right_host), (right_host, left_host)] {
        loop {
            let candidate = from
                .next_local_candidate(&session_id)
                .await
                .unwrap()
                .unwrap();
            if candidate.candidate.contains(" typ host") {
                to.add_ice_candidate(&session_id, candidate).await.unwrap();
                break;
            }
        }
    }
    tokio::try_join!(
        left_host.wait_connected(&session_id),
        right_host.wait_connected(&session_id)
    )
    .unwrap();
    let injected = Arc::new(StdMutex::new(Vec::<InputEvent>::new()));
    target
        .replace_control_input_for_test(RecordedInput(injected.clone()))
        .await;

    for (app, peer_app, context, access, role) in [
        (
            &controller,
            &target,
            &left_context,
            &left_access,
            WanSessionRole::Controller,
        ),
        (
            &target,
            &controller,
            &right_context,
            &right_access,
            WanSessionRole::Target,
        ),
    ] {
        install_authorization(
            app,
            role,
            &identity,
            peer_app.device_identities.machine_public_key().unwrap(),
            expires_at_ms,
        )
        .await;
        let host = &app.webrtc_host;
        let mux: Arc<dyn TransportMuxPort> = host.transport_mux(&session_id).await.unwrap();
        let route = access.route_evidence("loopback-turn", 0).unwrap();
        let evidence = host
            .verify_active_wan_route(&session_id, route, WanRoutePolicyV3::DirectFirst)
            .await
            .unwrap();
        assert!(!evidence.uses_relay());
        let failover = Arc::new(
            RelayFailoverCoordinator::new(
                directory.clone(),
                Arc::new(LocallyNegotiatedReplacement(Arc::clone(host))),
                Arc::new(ServiceRelayInputBarrier::new(app)),
                Arc::new(SystemRelayClock),
                Duration::from_millis(100),
            )
            .unwrap(),
        );
        failover
            .install_verified_session(
                context.clone(),
                Arc::clone(access),
                "loopback-turn",
                evidence,
                Arc::clone(&mux),
            )
            .await
            .unwrap();
        app.bind_relay_failover_coordinator(failover).unwrap();
        let authority = direct_authority(&identity, role, access, expires_at_ms);
        bind_verified_mux(app, authority.clone(), mux)
            .await
            .unwrap();
        if role == WanSessionRole::Target {
            ServiceWanControlInputPort::new(app)
                .enable_input(&authority)
                .await
                .unwrap();
        }
    }

    let ipc = IpcServer::new(controller.clone());
    let keyboard = ControlInputEvent::Key {
        key: ControlInputKey::VirtualKey { code: 65 },
        pressed: true,
    };
    let wheel = ControlInputEvent::MouseWheel { delta: 120 };
    let mouse = ControlInputEvent::MouseButton {
        button: ControlInputButton::Left,
        pressed: true,
    };
    let send = |event| {
        ipc.handle_request(IpcRequest::SendControlInput {
            session_id: session_id.clone(),
            event,
        })
    };
    assert!(matches!(
        send(keyboard.clone()).await,
        IpcResponse::ControlInputAccepted { event_count: 1, .. }
    ));
    assert!(matches!(
        send(wheel.clone()).await,
        IpcResponse::ControlInputAccepted { event_count: 1, .. }
    ));

    let (binding, generation) = ServiceWanControlInputPort::new(&controller)
        .resolve_binding(&session_id)
        .await
        .unwrap();
    assert_eq!(generation, 0);
    let left_next = directory
        .access(&RelayAccessContext::for_refresh(&session_id.0, 1, &target_id.0, 0).unwrap())
        .unwrap();
    let right_next = directory
        .access(&RelayAccessContext::for_refresh(&session_id.0, 1, &controller_id.0, 0).unwrap())
        .unwrap();
    for app in [&controller, &target] {
        ServiceRelayInputBarrier::new(app)
            .freeze_after_release(&session_id)
            .await
            .unwrap();
    }
    let left_pending = left_host
        .begin_replacement(
            &session_id,
            1,
            left_next
                .credentials_for("loopback-turn")
                .unwrap()
                .apply_relay_only(PeerConnectionConfig::default()),
        )
        .await
        .unwrap();
    let right_pending = right_host
        .begin_replacement_from_offer(
            &session_id,
            1,
            right_next
                .credentials_for("loopback-turn")
                .unwrap()
                .apply_relay_only(PeerConnectionConfig {
                    role: PeerConnectionRole::Answerer,
                    ..PeerConnectionConfig::default()
                }),
            left_pending.local_description(),
        )
        .await
        .unwrap();
    left_host
        .accept_replacement_answer(&left_pending, right_pending.local_description())
        .await
        .unwrap();
    let (left_candidate, right_candidate) = tokio::try_join!(
        left_host.next_replacement_candidate(&left_pending),
        right_host.next_replacement_candidate(&right_pending),
    )
    .unwrap();
    left_host
        .add_replacement_candidate(&left_pending, right_candidate)
        .await
        .unwrap();
    right_host
        .add_replacement_candidate(&right_pending, left_candidate)
        .await
        .unwrap();
    let (left_proof, right_proof) = tokio::try_join!(
        left_host.validate_replacement(
            &left_pending,
            left_next.route_evidence("loopback-turn", 1).unwrap()
        ),
        right_host.validate_replacement(
            &right_pending,
            right_next.route_evidence("loopback-turn", 1).unwrap()
        ),
    )
    .unwrap();
    let (left_mux, right_mux) = tokio::try_join!(
        left_host.commit_replacement(left_pending, left_proof),
        right_host.commit_replacement(right_pending, right_proof),
    )
    .unwrap();
    assert!(Arc::ptr_eq(&binding.mux, &left_mux));
    assert!(
        matches!(send(keyboard.clone()).await, IpcResponse::RemoteAccessError { failure, .. } if failure.code == RemoteReasonCode::RouteLost)
    );
    for app in [&controller, &target] {
        let outcome = app
            .relay_failover_coordinator()
            .unwrap()
            .observe_health(&session_id, 0, RelayConnectionHealth::Failed)
            .await
            .unwrap();
        assert!(
            matches!(outcome, RelayRecoveryOutcome::Migrated { evidence } if evidence.generation() == 1)
        );
    }
    assert!(binding.lock_route(&controller, Some(0)).await.is_err());

    let mut authorization = controller
        .session_authorizations
        .active_control_authorization(&session_id, now_ms())
        .await
        .unwrap();
    let sign = |auth: &crate::session_authorization::ActiveControlAuthorization, generation| {
        build_signed_envelope(
            &controller,
            auth,
            controller_id.clone(),
            target_id.clone(),
            PermissionScope::InputKeyboard,
            1,
            100,
            ControlEvent::Key {
                key: 66,
                pressed: true,
            },
            generation,
        )
        .unwrap()
    };
    let old_generation = sign(&authorization, 0);
    assert_frame_denied(
        &binding,
        old_generation.clone(),
        RemoteReasonCode::IdentityMismatch,
    )
    .await;
    authorization.grant_id = [0x53; 32];
    assert_frame_denied(
        &binding,
        sign(&authorization, 1),
        RemoteReasonCode::GrantRevoked,
    )
    .await;

    let previous_commitment = control_request_commitment(
        &old_generation,
        &control_signing_bytes(&old_generation.payload, 0).unwrap(),
    );
    let delayed_ack = signed_ack(
        &target,
        &old_generation,
        previous_commitment,
        Ok((ControlInputLane::Reliable, 1)),
        now_ms(),
    )
    .unwrap();
    assert_eq!(
        right_mux
            .send(transport_ack(
                &session_id,
                TransportLane::ControlReliable,
                old_generation.payload.sequence,
                delayed_ack,
            ))
            .await
            .unwrap(),
        TransportSendOutcome::Enqueued
    );

    assert!(matches!(
        send(keyboard.clone()).await,
        IpcResponse::ControlInputAccepted { event_count: 1, .. }
    ));
    assert!(matches!(
        send(wheel).await,
        IpcResponse::ControlInputAccepted { event_count: 1, .. }
    ));
    assert!(matches!(
        send(mouse).await,
        IpcResponse::ControlInputAccepted { event_count: 1, .. }
    ));
    right_host.close_session(&session_id).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while injected.lock().unwrap().len() < 8 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("receiver releases held keyboard and mouse input on disconnect");
    let events = injected.lock().unwrap().clone();
    let key = InputKey::VirtualKey(65);
    assert_eq!(
        &events[..6],
        &[
            InputEvent::Key { key, pressed: true },
            InputEvent::MouseWheel { delta: 120 },
            InputEvent::Key {
                key,
                pressed: false
            },
            InputEvent::Key { key, pressed: true },
            InputEvent::MouseWheel { delta: 120 },
            InputEvent::MouseButton {
                button: InputButton::Left,
                pressed: true
            },
        ]
    );
    assert_eq!(events.len(), 8);
    assert!(events[6..].contains(&InputEvent::Key {
        key,
        pressed: false
    }));
    assert!(events[6..].contains(&InputEvent::MouseButton {
        button: InputButton::Left,
        pressed: false
    }));
    left_host.close_session(&session_id).await.unwrap();
    turn.close().await.unwrap();
}
