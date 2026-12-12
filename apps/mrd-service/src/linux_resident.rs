//! Linux headless machine owner. Graphical credentials belong to the login session.
use crate::{
    ipc_server::IpcServer, lan_discovery, security::linux_systemd as security, web_bridge,
    AppState, NoOpTray,
};
use anyhow::{Context, Result};
use mrd_proto::DeviceId;
use std::sync::{Arc, Mutex};
use tokio::signal::unix::{signal, SignalKind};

pub(crate) async fn run() -> Result<()> {
    let directory = security::protected_product_data_dir().map_err(anyhow::Error::msg)?;
    let protector = security::platform_secret_protector().map_err(anyhow::Error::msg)?;
    let state = Arc::new(
        AppState::open_persistent_with_tray_and_lan_discovery_config(
            Arc::new(Mutex::new(NoOpTray::new())),
            lan_discovery::LanDiscoveryConfig::from_env()?,
            directory.join("security-state-v2.sqlite3"),
            protector,
        )?,
    );
    let id = state
        .device_identities
        .machine_key_id()
        .context("missing machine identity")?
        .to_owned();
    let (_, name) = crate::app_state::default_lan_device_identity();
    state
        .devices
        .lock()
        .await
        .register_if_unregistered(DeviceId(id), name);
    let _binding = state.shutdown.bind_runtime()?;
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    lan_discovery::start_lan_discovery(state.clone()).await?;
    let public = crate::public_connection::spawn(state.clone()).await?;
    let core = IpcServer::new(state.clone());
    let management = IpcServer::new_management(state.clone());
    let status = web_bridge::spawn_linux_status(core.clone()).await?;
    let abort_status = status.as_ref().map(tokio::task::JoinHandle::abort_handle);
    let result = tokio::select! {
        result = web_bridge::wait_for_task(status) => result.context("status API stopped"),
        result = core.run() => result.context("machine IPC stopped"),
        result = management.run() => result.context("management IPC stopped"),
        _ = terminate.recv() => Ok(()),
        _ = interrupt.recv() => Ok(()),
        _ = crate::shutdown::wait_for_shutdown(&state) => Ok(()),
    };
    if let Some(status) = abort_status {
        status.abort();
    }
    let mode = mrd_ipc::ShutdownMode::Graceful;
    let _ = state.shutdown.request(mode.clone());
    tokio::time::timeout(crate::shutdown::cleanup_timeout(&mode), async {
        let sessions = state.sessions.lock().await.list_all();
        for session in sessions {
            crate::handlers::session::stop_session(&state, session.session_id).await;
        }
        public.shutdown().await?;
        state.webrtc_host.shutdown().await?;
        anyhow::Ok(())
    })
    .await
    .context("machine service shutdown timed out")??;
    result
}
