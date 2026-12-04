use axum::{
    body::{to_bytes, Body},
    extract::{Request, State},
    http::{HeaderMap, Method, StatusCode},
    response::Response,
    routing::any,
    Router,
};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use ed25519_dalek::{Signer, SigningKey};
use mrd_proto::{DeviceId, SessionId};
use mrd_relay_control::{
    RelayDirectoryCandidate, RelayDirectoryEndpoint, RelayDirectoryPayload,
    RelayDirectoryTransport, RelayReservation, SignedRelayDirectory,
    RELAY_DIRECTORY_FORMAT_VERSION,
};
use mrd_service::{
    relay::relay_peer_digest,
    wan_session::{
        backend::{
            HttpWanSessionBackend, ServiceWanSessionWorkflowBackend, WanRelayAccessRequest,
            WanSessionApproval, WanSessionBackend, WanSessionBackendError, WanSessionBinding,
            WanSessionStatus,
        },
        config::WanSessionBackendConfig,
        coordinator::WanSessionWorkflowBackend,
        model::{
            GrantBinding, RelayAccessBinding, WanSessionEvent, WanSessionIdentity, WanSessionRole,
            WanSessionState,
        },
        webrtc::GenerationZeroNegotiationContext,
    },
    AppState,
};
use mrd_signal_proto::{
    WanAccessModeV3, WanPermissionScopeV3, WanRoutePolicyV3, WanSessionRequestV3,
};
use ring::digest::{digest, SHA256};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    io::{self, Write},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tracing_subscriber::fmt::MakeWriter;

static PRIVATE_SEQUENCE: AtomicU64 = AtomicU64::new(1);

fn signing_key() -> SigningKey {
    SigningKey::from_bytes(&[0x53; 32])
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("wall clock after epoch")
        .as_millis()
        .try_into()
        .expect("wall clock fits u64")
}

fn private_material(domain: &str) -> String {
    format!(
        "opaque-{domain}-{}-{}",
        std::process::id(),
        PRIVATE_SEQUENCE.fetch_add(1, Ordering::Relaxed)
    )
}

fn request() -> WanSessionRequestV3 {
    WanSessionRequestV3 {
        session_id: SessionId("wan-session-1".into()),
        idempotency_key: [7; 16],
        controller_device_id: DeviceId("controller-1".into()),
        target_device_id: DeviceId("target-1".into()),
        access_mode: WanAccessModeV3::Attended,
        requested_scopes: vec![
            WanPermissionScopeV3::InputKeyboard,
            WanPermissionScopeV3::ScreenView,
        ],
        requested_profile: None,
        route_policy: WanRoutePolicyV3::RelayOnly,
    }
}

fn binding(request: &WanSessionRequestV3) -> WanSessionBinding {
    WanSessionBinding::new(
        request.session_id.clone(),
        request.controller_device_id.clone(),
        request.target_device_id.clone(),
    )
    .expect("valid WAN session binding")
}

#[derive(Clone)]
struct CapturedRequest {
    method: Method,
    path: String,
    query: Option<String>,
    headers: HeaderMap,
    body: Vec<u8>,
}

#[derive(Clone)]
enum FakeMode {
    Normal,
    FutureRelayDirectory,
    FutureRelayDirectoryAfterDelay(Duration),
    Delay(Duration),
    FailFirst(StatusCode),
    AlwaysStatus(StatusCode, String),
    Oversized(usize),
    MismatchedSession,
    TemporaryAuthority(Value),
}

#[derive(Clone)]
struct FakeState {
    canonical_request: WanSessionRequestV3,
    commitment: String,
    turn_username: String,
    turn_credential: String,
    captured: Arc<Mutex<Vec<CapturedRequest>>>,
    mode: FakeMode,
}

struct FakeBackend {
    base_url: String,
    state: FakeState,
    task: tokio::task::JoinHandle<()>,
}

#[derive(Clone, Default)]
struct TraceBuffer(Arc<Mutex<Vec<u8>>>);

struct TraceWriter(Arc<Mutex<Vec<u8>>>);

impl Write for TraceWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().expect("trace lock").extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'writer> MakeWriter<'writer> for TraceBuffer {
    type Writer = TraceWriter;

    fn make_writer(&'writer self) -> Self::Writer {
        TraceWriter(Arc::clone(&self.0))
    }
}

impl TraceBuffer {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().expect("trace lock")).into_owned()
    }
}

impl Drop for FakeBackend {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl FakeBackend {
    async fn spawn(request: WanSessionRequestV3) -> Self {
        Self::spawn_with_mode(request, FakeMode::Normal).await
    }

    async fn spawn_with_mode(request: WanSessionRequestV3, mode: FakeMode) -> Self {
        let state = FakeState {
            commitment: request.commitment().expect("request commitment"),
            canonical_request: request,
            turn_username: private_material("turn-user"),
            turn_credential: private_material("turn-credential"),
            captured: Arc::new(Mutex::new(Vec::new())),
            mode,
        };
        let app = Router::new()
            .fallback(any(fake_backend))
            .with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind fake WAN backend");
        let address = listener.local_addr().expect("fake backend address");
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self {
            base_url: format!("http://{address}/api/v1/"),
            state,
            task,
        }
    }

    fn requests(&self) -> Vec<CapturedRequest> {
        self.state.captured.lock().expect("capture lock").clone()
    }
}

async fn fake_backend(State(state): State<FakeState>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let body = to_bytes(body, 64 * 1024)
        .await
        .map(|value| value.to_vec())
        .unwrap_or_default();
    let request_number = {
        let mut captured = state.captured.lock().expect("capture lock");
        captured.push(CapturedRequest {
            method: parts.method.clone(),
            path: parts.uri.path().to_owned(),
            query: parts.uri.query().map(str::to_owned),
            headers: parts.headers,
            body: body.clone(),
        });
        captured.len()
    };

    match &state.mode {
        FakeMode::Delay(duration) | FakeMode::FutureRelayDirectoryAfterDelay(duration) => {
            tokio::time::sleep(*duration).await
        }
        FakeMode::FailFirst(status) if request_number == 1 => {
            return Response::builder()
                .status(*status)
                .body(Body::empty())
                .expect("transient fake response");
        }
        FakeMode::AlwaysStatus(status, body) => {
            return Response::builder()
                .status(*status)
                .body(Body::from(body.clone()))
                .expect("status fake response");
        }
        FakeMode::Oversized(size) => {
            return Response::builder()
                .status(StatusCode::OK)
                .body(Body::from(vec![b'x'; *size]))
                .expect("oversized fake response");
        }
        FakeMode::Normal
        | FakeMode::FutureRelayDirectory
        | FakeMode::FailFirst(_)
        | FakeMode::MismatchedSession
        | FakeMode::TemporaryAuthority(_) => {}
    }

    let status = if parts.uri.path().ends_with("/approve")
        || parts.uri.path().ends_with("/approve-same-account")
    {
        "approved"
    } else if parts.uri.path().ends_with("/reject") {
        "rejected"
    } else if parts.uri.path().ends_with("/close") {
        "closed"
    } else if parts.uri.path().ends_with("/revoke") {
        "revoked"
    } else {
        "requested"
    };
    let mut response = if parts.uri.path().ends_with("/same-account") {
        json!({"trusted": true})
    } else if parts.uri.path() == "/api/v1/relays/access" {
        let request: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        let requested_generation = request
            .get("generation")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let authoritative_generation = if request
            .get("refresh")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            requested_generation.saturating_add(1)
        } else {
            requested_generation
        };
        relay_access_response(&state, authoritative_generation)
    } else {
        session_response(&state, status)
    };
    if let FakeMode::TemporaryAuthority(extra) = &state.mode {
        for (key, value) in extra.as_object().unwrap() {
            response[key] = value.clone();
        }
    }
    if matches!(state.mode, FakeMode::MismatchedSession) {
        response["session_id"] = json!("another-session");
    }
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::to_vec(&response).expect("encode fake response"),
        ))
        .expect("fake response")
}

fn session_response(state: &FakeState, status: &str) -> Value {
    let approved = status == "approved";
    json!({
        "session_id": state.canonical_request.session_id,
        "request": state.canonical_request,
        "request_commitment": state.commitment,
        "status": status,
        "approved_scopes": if approved { json!(["screen.view"]) } else { Value::Null },
        "approved_profile": null,
        "policy_revision": if approved { json!(29) } else { Value::Null },
        "policy_expires_at": if approved { json!("2026-08-26T12:05:00Z") } else { Value::Null },
        "grant_expires_at": if approved { json!("2026-08-26T12:05:00Z") } else { Value::Null },
        "active_relay_generation": if approved { json!(0) } else { Value::Null }
    })
}

fn relay_access_response(state: &FakeState, generation: u64) -> Value {
    let issued_at_ms = if matches!(
        state.mode,
        FakeMode::FutureRelayDirectory | FakeMode::FutureRelayDirectoryAfterDelay(_)
    ) {
        now_ms().saturating_add(30_000)
    } else {
        now_ms().saturating_sub(1_000)
    };
    let expires_at_ms = issued_at_ms.saturating_add(120_000);
    let payload = RelayDirectoryPayload {
        format_version: RELAY_DIRECTORY_FORMAT_VERSION,
        policy_revision: 29,
        directory_id: "directory-wan-session-1".into(),
        issued_at_ms,
        expires_at_ms,
        session_id: state.canonical_request.session_id.0.clone(),
        intended_peer_digest: relay_peer_digest("target-1").expect("peer digest"),
        candidates: vec![RelayDirectoryCandidate {
            node_id: "relay-a".into(),
            region: "region-a".into(),
            failure_domain: "host-a".into(),
            endpoints: vec![RelayDirectoryEndpoint {
                transport: RelayDirectoryTransport::Udp,
                host: "relay-a.example.test".into(),
                port: 3478,
            }],
            capabilities: 1,
            load_class: 1,
            selection_reason: "preferred-region".into(),
            reservation: RelayReservation {
                reservation_id: "reservation-wan-session-1-a".into(),
                expires_at_ms,
            },
        }],
    };
    let signature = signing_key().sign(&payload.canonical_signing_bytes().expect("canonical"));
    let directory = SignedRelayDirectory {
        payload,
        signing_key_id: "directory-key-1".into(),
        signature_b64: STANDARD.encode(signature.to_bytes()),
    };
    json!({
        "generation": generation,
        "directory_id": "directory-wan-session-1",
        "relay_url_digest": relay_url_digest(&["turn:relay-a.example.test:3478?transport=udp"]),
        "directory": directory,
        "credentials": [{
            "node_id": "relay-a",
            "urls": ["turn:relay-a.example.test:3478?transport=udp"],
            "username": state.turn_username,
            "credential": state.turn_credential,
            "expires_at_unix_seconds": (expires_at_ms / 1000) + 60
        }]
    })
}

fn relay_url_digest(urls: &[&str]) -> String {
    let mut urls = urls.to_vec();
    urls.sort_unstable();
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"MRD_RELAY_URLS_V1\0");
    for url in urls {
        bytes.extend_from_slice(&(url.len() as u32).to_be_bytes());
        bytes.extend_from_slice(url.as_bytes());
    }
    digest(&SHA256, &bytes)
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn client_config(base_url: &str, token: &str) -> WanSessionBackendConfig {
    client_config_with(base_url, token, Duration::from_secs(2), 64 * 1024, 1)
}

fn client_config_with(
    base_url: &str,
    token: &str,
    deadline: Duration,
    max_body_bytes: usize,
    max_attempts: usize,
) -> WanSessionBackendConfig {
    let key = signing_key();
    WanSessionBackendConfig::new(
        base_url,
        token,
        BTreeMap::from([(
            "directory-key-1".to_owned(),
            key.verifying_key().to_bytes().to_vec(),
        )]),
        deadline,
        max_body_bytes,
        max_attempts,
    )
    .expect("valid loopback test configuration")
}

fn assert_no_sensitive_text(text: &str, sensitive: &[&str]) {
    for value in sensitive {
        assert!(
            !text.contains(value),
            "observable WAN backend projection leaked sensitive material"
        );
    }
}

fn context_for_http_access(
    request: &WanSessionRequestV3,
    role: WanSessionRole,
    access: &RelayAccessBinding,
) -> GenerationZeroNegotiationContext {
    let now = now_ms();
    let commitment = request.commitment().unwrap();
    let grant_commitment = "3".repeat(64);
    let identity = WanSessionIdentity::new(
        request.session_id.clone(),
        request.controller_device_id.clone(),
        request.target_device_id.clone(),
        "1".repeat(64),
        "2".repeat(64),
        now + 60_000,
    )
    .unwrap();
    let grant = GrantBinding::new(
        commitment.clone(),
        vec![WanPermissionScopeV3::ScreenView],
        access.policy_revision(),
        now + 30_000,
        now + 30_000,
        request.route_policy,
    )
    .unwrap()
    .with_grant_commitment(grant_commitment.clone())
    .unwrap();
    let binding = RelayAccessBinding::generation_zero(
        access.policy_revision(),
        access.directory_id().to_owned(),
        access.primary_node_id().to_owned(),
        access.relay_url_digest().to_owned(),
    )
    .unwrap();
    let mut state = WanSessionState::new(role, identity);
    for event in [
        WanSessionEvent::BackendBound {
            request_commitment: commitment,
        },
        WanSessionEvent::AwaitingConsent {
            intent_commitment: "4".repeat(64),
        },
        WanSessionEvent::Granted(grant),
        WanSessionEvent::AccessBound(binding),
    ] {
        state.apply(event, now).unwrap();
    }
    GenerationZeroNegotiationContext::from_state(&state, grant_commitment, now).unwrap()
}

#[tokio::test]
async fn canonical_session_target_directory_supports_both_negotiation_roles() {
    let request = request();
    let server = FakeBackend::spawn(request.clone()).await;
    let backend = HttpWanSessionBackend::new(client_config(
        &server.base_url,
        &private_material("canonical-directory-auth"),
    ))
    .unwrap();
    let adapter = ServiceWanSessionWorkflowBackend::new(Arc::new(backend));
    let route = adapter
        .access_generation_zero(&binding(&request), 29, now_ms() + 5_000)
        .await
        .unwrap();
    let access = adapter.relay_access(&request.session_id).unwrap();
    assert_eq!(
        access.verified().directory().payload().intended_peer_digest,
        relay_peer_digest(&request.target_device_id.0).unwrap()
    );
    for role in [WanSessionRole::Target, WanSessionRole::Controller] {
        let context = context_for_http_access(&request, role, &route);
        let config = context
            .primary_peer_config(access.verified())
            .expect("canonical session target audience works for either participant");
        assert_eq!(
            config.role,
            match role {
                WanSessionRole::Controller => mrd_transport_webrtc::PeerConnectionRole::Offerer,
                WanSessionRole::Target => mrd_transport_webrtc::PeerConnectionRole::Answerer,
            }
        );
        assert_eq!(
            context.peer_device_id(),
            match role {
                WanSessionRole::Controller => &request.target_device_id,
                WanSessionRole::Target => &request.controller_device_id,
            }
        );
    }
    assert_eq!(server.requests().len(), 1);
}

#[tokio::test]
async fn canonical_session_target_directory_matches_the_service_install_context() {
    let request = request();
    let server = FakeBackend::spawn(request.clone()).await;
    let backend = HttpWanSessionBackend::new(client_config(
        &server.base_url,
        &private_material("canonical-install-auth"),
    ))
    .unwrap();
    let adapter = ServiceWanSessionWorkflowBackend::new(Arc::new(backend));
    let route = adapter
        .access_generation_zero(&binding(&request), 29, now_ms() + 5_000)
        .await
        .unwrap();
    let access = adapter.relay_access(&request.session_id).unwrap();
    for role in [WanSessionRole::Target, WanSessionRole::Controller] {
        let context = context_for_http_access(&request, role, &route);
        let install = context.relay_access_context().unwrap();
        assert_eq!(install.session_id, request.session_id.0);
        assert_eq!(install.policy_revision, route.policy_revision());
        assert_eq!(install.generation(), Some(0));
        assert_eq!(install.intended_peer_id, request.target_device_id.0);
        assert_eq!(
            install.intended_peer_digest(),
            access.verified().directory().payload().intended_peer_digest
        );
        let posted: Value = serde_json::from_slice(&server.requests()[0].body).unwrap();
        assert_eq!(serde_json::to_value(&install).unwrap(), posted);
    }
    assert_eq!(server.requests().len(), 1);
}

#[tokio::test]
async fn typed_operations_bind_ids_and_send_only_the_device_token_header() {
    let canonical_request = request();
    let expected_binding = binding(&canonical_request);
    let server = FakeBackend::spawn(canonical_request.clone()).await;
    let device_token = private_material("device-auth");
    let backend = HttpWanSessionBackend::new(client_config(&server.base_url, &device_token))
        .expect("construct WAN backend client");

    let created = backend
        .create(&canonical_request)
        .await
        .expect("create WAN session");
    let inspected = backend
        .inspect(&expected_binding)
        .await
        .expect("inspect WAN session");
    let approval = WanSessionApproval::new(vec![WanPermissionScopeV3::ScreenView], None)
        .expect("normalized approval");
    let approved = backend
        .approve(&expected_binding, &approval)
        .await
        .expect("approve WAN session");
    let rejected = backend
        .reject(&expected_binding)
        .await
        .expect("reject WAN session");
    let closed = backend
        .close(&expected_binding)
        .await
        .expect("close WAN session");
    let revoked = backend
        .revoke(&expected_binding)
        .await
        .expect("revoke WAN session");
    let access_request = WanRelayAccessRequest::generation_zero(expected_binding.clone(), 29)
        .expect("generation-zero request");
    let access = backend
        .access(&access_request)
        .await
        .expect("fetch generation zero");

    assert!(created.binding() == &expected_binding);
    assert!(inspected.binding() == &expected_binding);
    assert!(approved.binding() == &expected_binding);
    assert!(rejected.binding() == &expected_binding);
    assert!(closed.binding() == &expected_binding);
    assert!(revoked.binding() == &expected_binding);
    assert!(created.status() == WanSessionStatus::Requested);
    assert!(approved.status() == WanSessionStatus::Approved);
    assert!(rejected.status() == WanSessionStatus::Rejected);
    assert!(closed.status() == WanSessionStatus::Closed);
    assert!(revoked.status() == WanSessionStatus::Revoked);
    assert!(approved.active_relay_generation() == Some(0));
    assert!(access.binding() == &expected_binding);
    assert!(access.generation() == 0);
    assert!(access.directory_id() == "directory-wan-session-1");
    assert!(access.credential_for("relay-a").is_some());

    let captured = server.requests();
    assert!(captured.len() == 7);
    let expected = [
        (Method::POST, "/api/v1/device-sessions"),
        (Method::GET, "/api/v1/device-sessions/wan-session-1"),
        (
            Method::POST,
            "/api/v1/device-sessions/wan-session-1/approve",
        ),
        (Method::POST, "/api/v1/device-sessions/wan-session-1/reject"),
        (Method::POST, "/api/v1/device-sessions/wan-session-1/close"),
        (Method::POST, "/api/v1/device-sessions/wan-session-1/revoke"),
        (Method::POST, "/api/v1/relays/access"),
    ];
    for (captured, (method, path)) in captured.iter().zip(expected) {
        assert!(captured.method == method);
        assert!(captured.path == path);
        let device_header = captured.headers.get("x-rdesk-device-authorization");
        let expected_header = format!("Bearer {device_token}");
        assert!(device_header.is_some_and(|value| value.as_bytes() == expected_header.as_bytes()));
        assert!(captured.headers.get("authorization").is_none());
        assert!(captured.headers.get("proxy-authorization").is_none());
        assert!(captured.headers.get("cookie").is_none());
        assert!(!captured
            .body
            .windows(device_token.len())
            .any(|part| part == device_token.as_bytes()));
    }

    let create_body: Value = serde_json::from_slice(&captured[0].body).expect("create JSON");
    assert!(create_body.get("controller_device_id").is_none());
    assert!(create_body.get("target_device_id") == Some(&json!("target-1")));
    assert!(captured[1].body.is_empty());
    let access_body: Value = serde_json::from_slice(&captured[6].body).expect("access JSON");
    assert!(
        access_body
            == json!({
                "session_id": "wan-session-1",
                "policy_revision": 29,
                "intended_peer_id": "target-1",
                "generation": 0
            })
    );
}

#[tokio::test]
async fn future_relay_directory_rejection_survives_the_production_workflow_adapter() {
    let canonical_request = request();
    let expected_binding = binding(&canonical_request);
    let server =
        FakeBackend::spawn_with_mode(canonical_request.clone(), FakeMode::FutureRelayDirectory)
            .await;
    let device_auth = private_material("future-directory-device-auth");
    let backend: Arc<dyn WanSessionBackend> = Arc::new(
        HttpWanSessionBackend::new(client_config_with(
            &server.base_url,
            &device_auth,
            Duration::from_secs(3),
            64 * 1024,
            1,
        ))
        .unwrap(),
    );
    let adapter = ServiceWanSessionWorkflowBackend::new(backend);
    let error = adapter
        .access_generation_zero(&expected_binding, 29, now_ms() + 5_000)
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "WAN session relay directory is not yet valid"
    );
    assert_eq!(
        server.requests().len(),
        1,
        "local re-verification must not repeat the POST"
    );
    assert!(adapter
        .relay_access(&canonical_request.session_id)
        .is_none());
    assert_no_sensitive_text(
        &format!("{error:?} {error}"),
        &[
            &device_auth,
            &server.state.turn_username,
            &server.state.turn_credential,
        ],
    );
}

#[tokio::test]
async fn relay_access_response_and_reverification_share_the_original_http_deadline() {
    let canonical_request = request();
    let expected_binding = binding(&canonical_request);
    let server = FakeBackend::spawn_with_mode(
        canonical_request.clone(),
        FakeMode::FutureRelayDirectoryAfterDelay(Duration::from_millis(80)),
    )
    .await;
    let device_auth = private_material("delayed-directory-device-auth");
    let budget = Duration::from_millis(250);
    let backend: Arc<dyn WanSessionBackend> = Arc::new(
        HttpWanSessionBackend::new(client_config_with(
            &server.base_url,
            &device_auth,
            budget,
            64 * 1024,
            1,
        ))
        .unwrap(),
    );
    let adapter = ServiceWanSessionWorkflowBackend::new(backend);
    let started = tokio::time::Instant::now();
    let error = adapter
        .access_generation_zero(&expected_binding, 29, now_ms() + 5_000)
        .await
        .unwrap_err();
    assert_eq!(
        error,
        mrd_service::wan_session::coordinator::WanSessionPortError::DeadlineExceeded
    );
    assert!(started.elapsed() >= budget);
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "response parsing must not restart the operation budget"
    );
    assert_eq!(
        server.requests().len(),
        1,
        "waiting for local validity must never repeat POST"
    );
    assert!(adapter
        .relay_access(&canonical_request.session_id)
        .is_none());
}

#[tokio::test]
async fn invalid_relay_response_keeps_a_fixed_rejection_without_body_text() {
    let canonical_request = request();
    let expected_binding = binding(&canonical_request);
    let private_body = private_material("invalid-relay-response-body");
    let server = FakeBackend::spawn_with_mode(
        canonical_request.clone(),
        FakeMode::AlwaysStatus(StatusCode::OK, private_body.clone()),
    )
    .await;
    let device_auth = private_material("invalid-relay-response-device-auth");
    let backend: Arc<dyn WanSessionBackend> = Arc::new(
        HttpWanSessionBackend::new(client_config(&server.base_url, &device_auth)).unwrap(),
    );
    let adapter = ServiceWanSessionWorkflowBackend::new(backend);
    let error = adapter
        .access_generation_zero(&expected_binding, 29, now_ms() + 5_000)
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "WAN session port rejected the operation");
    assert!(adapter
        .relay_access(&canonical_request.session_id)
        .is_none());
    assert_no_sensitive_text(
        &format!("{error:?} {error}"),
        &[&private_body, &device_auth],
    );
}

#[tokio::test]
async fn same_account_requests_bind_both_signed_keys_and_do_not_retry_approval() {
    let canonical_request = request();
    let binding = binding(&canonical_request);
    let server = FakeBackend::spawn(canonical_request).await;
    let backend =
        HttpWanSessionBackend::new(client_config(&server.base_url, "target-token")).unwrap();
    let controller_key = "a".repeat(64);
    let target_key = "b".repeat(64);
    assert!(backend
        .same_account(&binding, &controller_key, &target_key)
        .await
        .unwrap());
    let approval = WanSessionApproval::new(vec![WanPermissionScopeV3::ScreenView], None).unwrap();
    assert_eq!(
        backend
            .approve_same_account(&binding, &approval, &controller_key, &target_key)
            .await
            .unwrap()
            .status(),
        WanSessionStatus::Approved
    );
    assert!(backend
        .same_account(&binding, "bad", &target_key)
        .await
        .is_err());
    let captured = server.requests();
    assert_eq!(captured.len(), 2);
    for (entry, suffix, method) in [
        (&captured[0], "same-account", Method::GET),
        (&captured[1], "approve-same-account", Method::POST),
    ] {
        assert_eq!(
            entry.path,
            format!("/api/v1/device-sessions/wan-session-1/{suffix}")
        );
        assert_eq!(entry.method, method);
        assert_eq!(
            entry.query.as_deref(),
            Some(format!("controller_key_id={controller_key}&target_key_id={target_key}").as_str())
        );
        assert_eq!(
            entry.headers.get("x-rdesk-device-authorization").unwrap(),
            "Bearer target-token"
        );
    }
    assert_eq!(
        serde_json::from_slice::<Value>(&captured[1].body).unwrap(),
        json!({"approved_scopes":["screen.view"],"approved_profile":null})
    );

    let failed = FakeBackend::spawn_with_mode(
        request(),
        FakeMode::AlwaysStatus(StatusCode::CONFLICT, "conflict".into()),
    )
    .await;
    let backend =
        HttpWanSessionBackend::new(client_config(&failed.base_url, "target-token")).unwrap();
    assert_eq!(
        backend
            .approve_same_account(&binding, &approval, &controller_key, &target_key)
            .await
            .unwrap_err(),
        WanSessionBackendError::Conflict
    );
    assert_eq!(failed.requests().len(), 1);
}

#[tokio::test]
async fn production_workflow_adapter_maps_exact_backend_grant_and_primary_route() {
    let canonical_request = request();
    let expected_binding = binding(&canonical_request);
    let server = FakeBackend::spawn(canonical_request.clone()).await;
    let backend: Arc<dyn WanSessionBackend> = Arc::new(
        HttpWanSessionBackend::new(client_config(
            &server.base_url,
            &private_material("workflow-device-auth"),
        ))
        .expect("construct WAN backend client"),
    );
    let adapter = ServiceWanSessionWorkflowBackend::new(backend);

    let created = adapter
        .create(&canonical_request, now_ms() + 5_000)
        .await
        .expect("workflow create");
    let approval = WanSessionApproval::new(vec![WanPermissionScopeV3::ScreenView], None)
        .expect("normalized approval");
    let approved = adapter
        .approve(&expected_binding, &approval, now_ms() + 5_000)
        .await
        .expect("workflow approve");
    let access = adapter
        .access_generation_zero(&expected_binding, 29, now_ms() + 5_000)
        .await
        .expect("workflow generation zero access");
    assert!(adapter
        .relay_access(&canonical_request.session_id)
        .is_some());
    adapter
        .close_session(&canonical_request.session_id, true)
        .await
        .expect("workflow cleanup revokes failed backend session");
    let request_count_after_revoke = server.requests().len();
    adapter
        .close_session(&canonical_request.session_id, true)
        .await
        .expect("workflow cleanup is idempotent");
    assert!(adapter
        .relay_access(&canonical_request.session_id)
        .is_none());

    assert_eq!(created.status(), WanSessionStatus::Requested);
    assert_eq!(approved.status(), WanSessionStatus::Approved);
    assert_eq!(
        approved.grant().expect("approved grant").approved_scopes(),
        &[WanPermissionScopeV3::ScreenView]
    );
    assert_eq!(access.policy_revision(), 29);
    assert_eq!(access.generation(), 0);
    assert_eq!(access.directory_id(), "directory-wan-session-1");
    assert_eq!(access.primary_node_id(), "relay-a");
    assert_eq!(server.requests().len(), request_count_after_revoke);
    assert!(server
        .requests()
        .iter()
        .any(|request| request.path.ends_with("/revoke")));
}

#[tokio::test]
async fn debug_errors_tracing_and_safe_snapshots_never_expose_owned_secrets() {
    let canonical_request = request();
    let expected_binding = binding(&canonical_request);
    let server = FakeBackend::spawn(canonical_request).await;
    let device_token = private_material("device-auth");
    let config = client_config(&server.base_url, &device_token);
    let backend = HttpWanSessionBackend::new(config.clone()).expect("WAN client");
    let access_request = WanRelayAccessRequest::generation_zero(expected_binding, 29)
        .expect("generation-zero request");
    let access = backend
        .access(&access_request)
        .await
        .expect("fetch generation zero");
    let credential = access
        .credential_for("relay-a")
        .expect("node-bound credential");

    let debug_projection = format!("{config:?} {backend:?} {access:?} {credential:?}");
    let safe_snapshot = serde_json::to_string(&access.safe_snapshot()).expect("safe snapshot");
    let trace_buffer = TraceBuffer::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(trace_buffer.clone())
        .without_time()
        .with_ansi(false)
        .finish();
    tracing::subscriber::with_default(subscriber, || {
        tracing::info!(client = ?backend, relay_access = ?access, "WAN backend canary");
    });
    let trace_projection = trace_buffer.text();
    for projection in [&debug_projection, &safe_snapshot, &trace_projection] {
        assert_no_sensitive_text(
            projection,
            &[
                &device_token,
                &server.state.turn_username,
                &server.state.turn_credential,
                "relay-a.example.test",
            ],
        );
    }
}

#[tokio::test]
async fn idempotent_requests_retry_with_the_exact_same_body() {
    let canonical_request = request();
    let server = FakeBackend::spawn_with_mode(
        canonical_request.clone(),
        FakeMode::FailFirst(StatusCode::SERVICE_UNAVAILABLE),
    )
    .await;
    let token = private_material("device-auth");
    let backend = HttpWanSessionBackend::new(client_config_with(
        &server.base_url,
        &token,
        Duration::from_secs(2),
        64 * 1024,
        2,
    ))
    .expect("WAN client");

    backend
        .create(&canonical_request)
        .await
        .expect("retry idempotent create");

    let captured = server.requests();
    assert!(captured.len() == 2);
    assert!(captured[0].method == Method::POST);
    assert!(captured[0].path == "/api/v1/device-sessions");
    assert!(captured[0].body == captured[1].body);
}

#[tokio::test]
async fn state_changes_and_generation_refresh_are_never_automatically_retried() {
    let canonical_request = request();
    let expected_binding = binding(&canonical_request);
    let token = private_material("device-auth");

    let transition_server = FakeBackend::spawn_with_mode(
        canonical_request.clone(),
        FakeMode::FailFirst(StatusCode::SERVICE_UNAVAILABLE),
    )
    .await;
    let transition_backend = HttpWanSessionBackend::new(client_config_with(
        &transition_server.base_url,
        &token,
        Duration::from_secs(2),
        64 * 1024,
        3,
    ))
    .expect("WAN client");
    let approval =
        WanSessionApproval::new(vec![WanPermissionScopeV3::ScreenView], None).expect("approval");
    assert!(
        transition_backend
            .approve(&expected_binding, &approval)
            .await
            == Err(WanSessionBackendError::Unavailable)
    );
    assert!(transition_server.requests().len() == 1);

    let refresh_server = FakeBackend::spawn_with_mode(
        canonical_request,
        FakeMode::FailFirst(StatusCode::SERVICE_UNAVAILABLE),
    )
    .await;
    let refresh_backend = HttpWanSessionBackend::new(client_config_with(
        &refresh_server.base_url,
        &token,
        Duration::from_secs(2),
        64 * 1024,
        3,
    ))
    .expect("WAN client");
    let refresh = WanRelayAccessRequest::exact_generation(expected_binding, 29, 0, true)
        .expect("refresh request");
    assert!(matches!(
        refresh_backend.access(&refresh).await,
        Err(WanSessionBackendError::Unavailable)
    ));
    assert!(refresh_server.requests().len() == 1);
}

#[tokio::test]
async fn refresh_uses_the_authoritative_next_generation_from_the_backend() {
    let canonical_request = request();
    let expected_binding = binding(&canonical_request);
    let server = FakeBackend::spawn(canonical_request).await;
    let token = private_material("device-auth");
    let backend =
        HttpWanSessionBackend::new(client_config(&server.base_url, &token)).expect("WAN client");
    let refresh = WanRelayAccessRequest::exact_generation(expected_binding, 29, 0, true)
        .expect("refresh request");

    let access = backend.access(&refresh).await.expect("refresh access");

    assert!(access.generation() == 1);
    assert!(access.directory_id() == "directory-wan-session-1");
}

#[tokio::test]
async fn response_bodies_and_total_operation_time_are_strictly_bounded() {
    let canonical_request = request();
    let expected_binding = binding(&canonical_request);
    let token = private_material("device-auth");

    let oversized =
        FakeBackend::spawn_with_mode(canonical_request.clone(), FakeMode::Oversized(2 * 1024))
            .await;
    let backend = HttpWanSessionBackend::new(client_config_with(
        &oversized.base_url,
        &token,
        Duration::from_secs(1),
        1024,
        1,
    ))
    .expect("bounded WAN client");
    assert!(
        backend.inspect(&expected_binding).await == Err(WanSessionBackendError::ResponseTooLarge)
    );

    let delayed = FakeBackend::spawn_with_mode(
        canonical_request,
        FakeMode::Delay(Duration::from_millis(500)),
    )
    .await;
    let backend = HttpWanSessionBackend::new(client_config_with(
        &delayed.base_url,
        &token,
        Duration::from_millis(100),
        64 * 1024,
        3,
    ))
    .expect("deadline WAN client");
    let started = tokio::time::Instant::now();
    assert!(
        backend.inspect(&expected_binding).await == Err(WanSessionBackendError::DeadlineExceeded)
    );
    assert!(started.elapsed() < Duration::from_millis(400));
    assert!(delayed.requests().len() == 1);
}

#[tokio::test]
async fn status_and_binding_failures_have_stable_body_free_errors() {
    let canonical_request = request();
    let expected_binding = binding(&canonical_request);
    let token = private_material("device-auth");
    let cases = [
        (
            StatusCode::BAD_REQUEST,
            WanSessionBackendError::InvalidRequest,
        ),
        (
            StatusCode::UNAUTHORIZED,
            WanSessionBackendError::Unauthorized,
        ),
        (StatusCode::FORBIDDEN, WanSessionBackendError::Unauthorized),
        (StatusCode::NOT_FOUND, WanSessionBackendError::NotFound),
        (StatusCode::CONFLICT, WanSessionBackendError::Conflict),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            WanSessionBackendError::Unavailable,
        ),
    ];
    for (status, expected) in cases {
        let raw_body = private_material("raw-backend-body");
        let server = FakeBackend::spawn_with_mode(
            canonical_request.clone(),
            FakeMode::AlwaysStatus(status, raw_body.clone()),
        )
        .await;
        let backend = HttpWanSessionBackend::new(client_config(&server.base_url, &token))
            .expect("WAN client");
        let error = backend
            .inspect(&expected_binding)
            .await
            .expect_err("stable error");
        assert!(error == expected);
        assert_no_sensitive_text(&format!("{error:?} {error}"), &[&raw_body, &token]);
    }

    let server = FakeBackend::spawn_with_mode(canonical_request, FakeMode::MismatchedSession).await;
    let backend =
        HttpWanSessionBackend::new(client_config(&server.base_url, &token)).expect("WAN client");
    assert!(
        backend.inspect(&expected_binding).await == Err(WanSessionBackendError::BindingMismatch)
    );
}

#[tokio::test]
async fn dropping_a_call_cancels_it_without_a_detached_retry() {
    let canonical_request = request();
    let expected_binding = binding(&canonical_request);
    let server =
        FakeBackend::spawn_with_mode(canonical_request, FakeMode::Delay(Duration::from_secs(1)))
            .await;
    let token = private_material("device-auth");
    let backend = HttpWanSessionBackend::new(client_config_with(
        &server.base_url,
        &token,
        Duration::from_secs(2),
        64 * 1024,
        3,
    ))
    .expect("WAN client");
    let task = tokio::spawn(async move { backend.inspect(&expected_binding).await });
    tokio::time::timeout(Duration::from_secs(1), async {
        while server.requests().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("first request was sent");

    task.abort();
    assert!(task.await.expect_err("call was cancelled").is_cancelled());
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(server.requests().len() == 1);
}

#[tokio::test]
async fn app_state_binds_the_service_owned_backend_exactly_once() {
    let server = FakeBackend::spawn(request()).await;
    let token = private_material("device-auth");
    let backend: Arc<dyn WanSessionBackend> = Arc::new(
        HttpWanSessionBackend::new(client_config(&server.base_url, &token)).expect("WAN client"),
    );
    let state = AppState::new();
    assert!(state.wan_session_backend().is_none());
    state
        .bind_wan_session_backend(Arc::clone(&backend))
        .expect("first bind");
    assert!(state.wan_session_backend().is_some());
    assert!(state.bind_wan_session_backend(backend).is_err());
}

#[test]
fn configuration_rejects_remote_cleartext_and_endpoint_userinfo() {
    let token = private_material("device-auth");
    let trusted_keys = BTreeMap::from([(
        "directory-key-1".to_owned(),
        signing_key().verifying_key().to_bytes().to_vec(),
    )]);
    for endpoint in [
        "http://control.example.test/api/v1/",
        "https://user@control.example.test/api/v1/",
        "https://control.example.test/api/v1/?token=value",
    ] {
        assert!(WanSessionBackendConfig::new(
            endpoint,
            &token,
            trusted_keys.clone(),
            Duration::from_secs(2),
            64 * 1024,
            1,
        )
        .is_err());
    }
    assert!(WanSessionBackendConfig::new(
        "https://control.example.test/api/v1/",
        &token,
        trusted_keys,
        Duration::from_secs(2),
        64 * 1024,
        0,
    )
    .is_err());
    assert!(WanSessionBinding::new(
        SessionId("escape/../session".into()),
        DeviceId("controller-1".into()),
        DeviceId("target-1".into()),
    )
    .is_err());
}

#[tokio::test]
async fn device_inspection_accepts_only_complete_typed_temporary_authority() {
    let mut request = request();
    request.controller_device_id = DeviceId("browser_0123456789abcdef0123456789abcdef".into());
    let fake=FakeBackend::spawn_with_mode(request.clone(),FakeMode::TemporaryAuthority(json!({"authority_kind":"temporary_password","temporary_access_generation":3,"target_auth_version":2}))).await;
    let backend = HttpWanSessionBackend::new(client_config(
        &fake.base_url,
        &private_material("temporary-device-auth"),
    ))
    .unwrap();
    assert!(
        backend.inspect(&binding(&request)).await.is_ok(),
        "valid device-authenticated temporary authority must parse"
    );
}

#[tokio::test]
async fn temporary_authority_rejects_partial_versions_unattended_and_extra_scopes() {
    let mut request = request();
    request.controller_device_id = DeviceId("browser_0123456789abcdef0123456789abcdef".into());
    let mut unattended_body = serde_json::to_value(&request).unwrap();
    unattended_body["access_mode"] = json!("unattended");
    for fields in [
        json!({"authority_kind":"temporary_password","temporary_access_generation":3,"target_auth_version":2,"request":unattended_body}),
        json!({"authority_kind":"temporary_password","temporary_access_generation":3}),
        json!({"authority_kind":"temporary_password","temporary_access_generation":0,"target_auth_version":2}),
        json!({"authority_kind":"account","temporary_access_generation":3,"target_auth_version":2}),
    ] {
        let fake =
            FakeBackend::spawn_with_mode(request.clone(), FakeMode::TemporaryAuthority(fields))
                .await;
        let backend = HttpWanSessionBackend::new(client_config(
            &fake.base_url,
            &private_material("temporary-device-auth"),
        ))
        .unwrap();
        assert!(matches!(
            backend.inspect(&binding(&request)).await,
            Err(WanSessionBackendError::InvalidResponse)
        ));
    }
    let fields = json!({"authority_kind":"temporary_password","temporary_access_generation":3,"target_auth_version":2});
    let mut input_only = request.clone();
    input_only.requested_scopes = vec![WanPermissionScopeV3::InputKeyboard];
    let mut files = request.clone();
    files.requested_scopes = vec![
        WanPermissionScopeV3::FileRead,
        WanPermissionScopeV3::ScreenView,
    ];
    let mut physical = request.clone();
    physical.controller_device_id = DeviceId("physical-controller".into());
    for forbidden in [input_only, files, physical] {
        let fake = FakeBackend::spawn_with_mode(
            forbidden.clone(),
            FakeMode::TemporaryAuthority(fields.clone()),
        )
        .await;
        let backend = HttpWanSessionBackend::new(client_config(
            &fake.base_url,
            &private_material("temporary-device-auth"),
        ))
        .unwrap();
        assert!(matches!(
            backend.inspect(&binding(&forbidden)).await,
            Err(WanSessionBackendError::InvalidResponse)
        ));
    }
}
