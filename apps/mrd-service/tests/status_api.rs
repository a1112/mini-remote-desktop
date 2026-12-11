use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use mrd_service::{
    app_state::AppState,
    ipc_server::IpcServer,
    web_bridge::{build_router, WebBridgeConfig},
};
use reqwest::{Client, StatusCode};
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use tokio::{net::TcpListener, task::JoinHandle};

fn fixture_token(byte: u8) -> String {
    URL_SAFE_NO_PAD.encode([byte; 32])
}

struct HttpFixture {
    url: String,
    task: JoinHandle<()>,
}

impl HttpFixture {
    async fn start(server: IpcServer, config: WebBridgeConfig) -> Self {
        let listener = TcpListener::bind(config.bind()).await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            axum::serve(listener, build_router(server, config))
                .await
                .unwrap();
        });
        Self { url, task }
    }
}

impl Drop for HttpFixture {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[test]
fn status_credentials_require_loopback_and_are_distinct_from_control() {
    let bind = "127.0.0.1:0".parse().unwrap();
    let token = fixture_token(1);
    assert!(WebBridgeConfig::status_only(bind, "").is_err());
    assert!(WebBridgeConfig::status_only(bind, "short").is_err());
    assert!(WebBridgeConfig::status_only("0.0.0.0:0".parse().unwrap(), &token).is_err());
    assert!(WebBridgeConfig::new(bind, None).is_err());
    assert!(WebBridgeConfig::new(bind, Some(" ".into()))
        .unwrap()
        .with_status_token(&token)
        .is_err());
    assert!(WebBridgeConfig::new(bind, Some(token.clone()))
        .unwrap()
        .with_status_token(&token)
        .is_err());
    let config = WebBridgeConfig::new(bind, Some(fixture_token(2)))
        .unwrap()
        .with_status_token(&token)
        .unwrap();
    assert!(!format!("{config:?}").contains(&token));
    assert!(!format!("{config:?}").contains(&fixture_token(2)));
}

#[tokio::test]
async fn scoped_status_access_preserves_the_legacy_bridge() {
    let status_token = fixture_token(1);
    let control_token = fixture_token(2);
    let state = Arc::new(AppState::new());
    let server = IpcServer::new(state.clone());
    let bind = "127.0.0.1:0".parse().unwrap();
    let config = WebBridgeConfig::new(bind, Some(control_token.clone()))
        .unwrap()
        .with_status_token(&status_token)
        .unwrap();
    let fixture = HttpFixture::start(server.clone(), config).await;
    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(6))
        .build()
        .unwrap();
    let service_url = format!("{}/v1/status/service", fixture.url);

    for section in ["service", "capabilities", "sessions"] {
        let url = format!("{}/v1/status/{section}", fixture.url);
        let missing = client.get(&url).send().await.unwrap();
        assert_eq!(missing.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(missing.headers()["www-authenticate"], "Bearer");
        assert_eq!(missing.headers()["cache-control"], "no-store");
        assert_eq!(
            missing.json::<Value>().await.unwrap()["error"]["code"],
            "E_STATUS_UNAUTHORIZED"
        );
        let wrong = client
            .get(&url)
            .bearer_auth(&control_token)
            .send()
            .await
            .unwrap();
        assert_eq!(wrong.status(), StatusCode::UNAUTHORIZED);
        let correct = client
            .get(&url)
            .bearer_auth(&status_token)
            .send()
            .await
            .unwrap();
        assert_eq!(correct.status(), StatusCode::OK);
        assert_eq!(correct.headers()["cache-control"], "no-store");
        assert_eq!(correct.json::<Value>().await.unwrap()["api_version"], 1);
    }
    let invalid = client
        .get(&service_url)
        .bearer_auth(fixture_token(3))
        .send()
        .await
        .unwrap();
    assert_eq!(invalid.status(), StatusCode::UNAUTHORIZED);

    for (header, value) in [
        ("host", "example.invalid"),
        ("origin", "http://localhost:9531"),
    ] {
        let response = client
            .get(&service_url)
            .header(header, value)
            .bearer_auth(&status_token)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }
    let response = client
        .post(&service_url)
        .bearer_auth(&status_token)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    for path in ["/v1/status/stop_session", "/v2/status/service"] {
        let response = client
            .get(format!("{}{path}", fixture.url))
            .bearer_auth(&status_token)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }
    let legacy_url = format!("{}/ipc", fixture.url);
    for (token, expected) in [(&status_token, "Error"), (&control_token, "ServiceHealth")] {
        let legacy = client
            .post(&legacy_url)
            .header("x-mrd-bridge-token", token)
            .json(&json!({ "request": { "type": "ServiceHealth" } }))
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(legacy["response"]["type"], expected);
        if expected == "Error" {
            assert_eq!(legacy["response"]["code"], "E_WEB_BRIDGE_UNAUTHORIZED");
        }
    }

    let replacement_token = fixture_token(4);
    let scoped = HttpFixture::start(
        server,
        WebBridgeConfig::status_only(bind, &replacement_token).unwrap(),
    )
    .await;
    for path in ["/", "/health", "/ipc", "/ws", "/resource"] {
        let response = client
            .get(format!("{}{path}", scoped.url))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }
    let revoked = client
        .get(format!("{}/v1/status/service", scoped.url))
        .bearer_auth(&status_token)
        .send()
        .await
        .unwrap();
    assert_eq!(revoked.status(), StatusCode::UNAUTHORIZED);

    state.mark_security_unhealthy();
    let unavailable = client
        .get(format!("{}/v1/status/capabilities", scoped.url))
        .bearer_auth(&replacement_token)
        .send()
        .await
        .unwrap();
    assert_eq!(unavailable.status(), StatusCode::SERVICE_UNAVAILABLE);
    let health = client
        .get(format!("{}/v1/status/service", scoped.url))
        .bearer_auth(&replacement_token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(health["data"]["running"], true);
    assert_eq!(health["data"]["healthy"], false);
}

#[cfg(unix)]
mod unix {
    use super::*;
    use mrd_application::ports::{SessionLifecycleState, SessionSnapshot};
    use mrd_ipc::{client::IpcClient, status::StatusReadV1, transport::IpcEndpoint, IpcResponse};
    use mrd_proto::{DeviceId, SessionId};
    use std::{fs::Permissions, os::unix::fs::PermissionsExt, path::PathBuf};
    use tokio::{
        signal::unix::{signal, SignalKind},
        sync::oneshot,
    };

    struct NativeFixture {
        _directory: tempfile::TempDir,
        state: Arc<AppState>,
        server: IpcServer,
        product: IpcEndpoint,
        management: IpcEndpoint,
        tasks: [JoinHandle<anyhow::Result<()>>; 2],
    }

    impl NativeFixture {
        async fn start() -> Self {
            let directory = tempfile::Builder::new()
                .prefix("mrd-status-")
                .permissions(Permissions::from_mode(0o700))
                .tempdir_in("/tmp")
                .unwrap();
            let product = IpcEndpoint::unix_socket(
                directory
                    .path()
                    .join("service.sock")
                    .to_string_lossy()
                    .into_owned(),
            );
            let management = IpcEndpoint::unix_socket(
                directory
                    .path()
                    .join("management.sock")
                    .to_string_lossy()
                    .into_owned(),
            );
            let state = Arc::new(AppState::new());
            set_session(&state, SessionLifecycleState::Connecting).await;
            let server = IpcServer::new_with_endpoint(state.clone(), product.clone());
            let manager =
                IpcServer::new_management_with_endpoint(state.clone(), management.clone());
            let tasks = [start_ipc(server.clone()).await, start_ipc(manager).await];
            Self {
                _directory: directory,
                state,
                server,
                product,
                management,
                tasks,
            }
        }
    }

    impl Drop for NativeFixture {
        fn drop(&mut self) {
            for task in &self.tasks {
                task.abort();
            }
        }
    }

    async fn start_ipc(server: IpcServer) -> JoinHandle<anyhow::Result<()>> {
        let (ready, waiting) = oneshot::channel();
        let task = tokio::spawn(async move { server.run_with_ready(ready).await });
        let ready = tokio::time::timeout(Duration::from_secs(5), waiting)
            .await
            .expect("IPC fixture startup timed out");
        if ready.is_err() {
            panic!("IPC fixture exited before readiness: {:?}", task.await);
        }
        task
    }

    async fn set_session(state: &AppState, lifecycle_state: SessionLifecycleState) {
        let session_id = SessionId("status-fixture-session".into());
        state.sessions.lock().await.insert(
            session_id.clone(),
            SessionSnapshot {
                session_id,
                transport: "quic".into(),
                source_device_id: None,
                target_device_id: Some(DeviceId("status-fixture-peer".into())),
                local_listen_addr: None,
                local_server_name: None,
                local_cert_der_b64: None,
                remote_listen_addr: None,
                remote_server_name: None,
                remote_cert_der_b64: None,
                lifecycle_state,
                last_error: Some("private diagnostic detail".into()),
                sender_active: false,
                receiver_active: false,
            },
        );
    }

    async fn external_status(url: &str, token: &str) -> Value {
        let cli = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../scripts/rdesk_status.py");
        let mut command = tokio::process::Command::new("python3");
        command
            .arg(cli)
            .arg("--url")
            .arg(url)
            .env("MRD_STATUS_READ_TOKEN", token)
            .kill_on_drop(true);
        let output = tokio::time::timeout(Duration::from_secs(10), command.output())
            .await
            .unwrap()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }

    #[tokio::test]
    #[ignore = "requires the documented Python 3 independent consumer"]
    async fn independent_consumer_reads_the_same_state_after_native_reconnect() {
        let token = fixture_token(4);
        let fixture = NativeFixture::start().await;
        let http = HttpFixture::start(
            fixture.server.clone(),
            WebBridgeConfig::status_only("127.0.0.1:0".parse().unwrap(), &token).unwrap(),
        )
        .await;
        let mut initial_native = IpcClient::with_endpoint(fixture.product.clone());
        assert!(matches!(
            initial_native.send_request(StatusReadV1::Sessions.ipc_request()).await.unwrap(),
            IpcResponse::SessionList { sessions } if sessions[0].state == "connecting"
        ));
        let initial = external_status(&http.url, &token).await;
        assert_eq!(initial["sessions"][0]["state"], "connecting");
        drop(initial_native);

        set_session(&fixture.state, SessionLifecycleState::Closed).await;
        let without_ui = external_status(&http.url, &token).await;
        assert_eq!(without_ui["service"], initial["service"]);
        assert_eq!(without_ui["service"]["healthy"], true);
        assert_eq!(
            without_ui["sessions"][0]["session_id"],
            "status-fixture-session"
        );
        assert_eq!(without_ui["sessions"][0]["state"], "closed");
        assert!(without_ui["sessions"][0].get("last_error").is_none());
        assert!(without_ui["sessions"][0].get("peer_device_id").is_none());

        let mut native = IpcClient::with_endpoint(fixture.product.clone());
        let IpcResponse::SessionList { sessions } = native
            .send_request(StatusReadV1::Sessions.ipc_request())
            .await
            .unwrap()
        else {
            panic!("expected native session list");
        };
        let projected = sessions
            .into_iter()
            .map(mrd_ipc::status::SessionStatusV1::from)
            .collect::<Vec<_>>();
        assert_eq!(
            serde_json::to_value(projected).unwrap(),
            without_ui["sessions"]
        );
        let IpcResponse::CapabilitySnapshot { snapshot } = native
            .send_request(StatusReadV1::Capabilities.ipc_request())
            .await
            .unwrap()
        else {
            panic!("expected native capabilities");
        };
        assert_eq!(
            serde_json::to_value(snapshot.platform).unwrap(),
            without_ui["capabilities"]["platform"]
        );
        assert_eq!(
            snapshot.schema_version,
            without_ui["capabilities"]["schema_version"]
        );
        let IpcResponse::ServiceHealth { status } =
            IpcClient::management_with_endpoint(fixture.management.clone())
                .send_request(StatusReadV1::Service.ipc_request())
                .await
                .unwrap()
        else {
            panic!("expected native health");
        };
        assert_eq!(serde_json::to_value(status).unwrap(), without_ui["service"]);
    }

    #[tokio::test]
    #[ignore = "serves disposable status and IPC endpoints for a native UI smoke"]
    async fn serve_status_ui_fixture() {
        if std::env::var_os("MRD_STATUS_UI_FIXTURE").is_none() {
            return;
        }
        tracing_subscriber::fmt()
            .without_time()
            .with_ansi(false)
            .with_max_level(tracing::Level::INFO)
            .init();
        let fixture = NativeFixture::start().await;
        let http = mrd_service::web_bridge::spawn_from_env(fixture.server.clone())
            .await
            .unwrap()
            .expect("configure the loopback status token");
        let IpcEndpoint::UnixSocket(product) = &fixture.product;
        let IpcEndpoint::UnixSocket(management) = &fixture.management;
        let mut advance = signal(SignalKind::user_defined1()).unwrap();
        println!(
            "STATUS_FIXTURE {}",
            json!({ "pid": std::process::id(), "product": product, "management": management })
        );
        let _ = tokio::time::timeout(Duration::from_secs(300), async {
            let shutdown = tokio::signal::ctrl_c();
            tokio::pin!(shutdown);
            tokio::select! {
                _ = &mut shutdown => {}
                _ = advance.recv() => {
                    set_session(&fixture.state, SessionLifecycleState::Closed).await;
                    println!("STATUS_FIXTURE_SESSION closed");
                    let _ = shutdown.await;
                }
            }
        })
        .await;
        http.abort();
    }
}
