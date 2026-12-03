//! In-process host for the same authorized LAN sessions as the resident service.
use crate::{ipc_server::IpcServer, lan_discovery, shutdown, AppState, NoOpTray};
use anyhow::{ensure, Context, Result};
use mrd_ipc::{IpcRequest, IpcResponse, ShutdownMode};
use mrd_kernel::{BackendSource, Kernel};
use mrd_proto::DeviceId;
use mrd_store_sqlite::SecretProtector;
use std::{
    fs::{File, OpenOptions},
    path::Path,
    sync::{Arc, Mutex},
};

pub struct EmbeddedHost {
    dispatcher: IpcServer,
    _binding: shutdown::RuntimeBinding,
    _store_lock: File,
}

impl EmbeddedHost {
    /// The caller provides a private application directory, a sealed-store protector and an
    /// independently trusted backend catalogue. No machine IPC listeners or UI are installed.
    pub async fn open(
        directory: &Path,
        protector: Arc<dyn SecretProtector>,
        kernel: Arc<Kernel>,
        name: &str,
        discovery: lan_discovery::LanDiscoveryConfig,
    ) -> Result<Self> {
        ensure!(
            !name.trim().is_empty() && name.len() <= 128,
            "invalid device name"
        );
        ensure!(
            directory.is_absolute(),
            "the embedded data directory must be absolute"
        );
        let metadata = directory.symlink_metadata()?;
        ensure!(metadata.is_dir(), "embedded data path must be a directory");
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            ensure!(
                metadata.uid() == unsafe { libc::geteuid() } && metadata.mode() & 0o077 == 0,
                "embedded data directory must be private"
            );
        }
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(directory.join("runtime.lock"))?;
        lock.try_lock()
            .context("embedded data directory is in use")?;
        let state = AppState::open_persistent_with_backends(
            Arc::new(Mutex::new(NoOpTray::new())),
            discovery,
            directory.join("security-state-v2.sqlite3"),
            protector,
            BackendSource::Embedded(kernel),
        )?;
        let id = state
            .device_identities
            .machine_key_id()
            .context("missing embedded identity")?
            .to_owned();
        state
            .devices
            .lock()
            .await
            .register_if_unregistered(DeviceId(id), name.to_owned());
        let state = Arc::new(state);
        let binding = state.shutdown.bind_runtime()?;
        lan_discovery::start_lan_discovery(state.clone()).await?;
        state.refresh_capability_snapshot_in_background();
        Ok(Self {
            dispatcher: IpcServer::new(state),
            _binding: binding,
            _store_lock: lock,
        })
    }

    pub async fn request(&self, request: IpcRequest) -> IpcResponse {
        self.dispatcher.handle_embedded(request).await
    }

    pub async fn shutdown(&self) -> Result<()> {
        let state = self.dispatcher.app_state();
        state.shutdown.request(ShutdownMode::Graceful)?;
        let sessions = state.sessions.lock().await.list_all();
        for session in sessions {
            crate::handlers::session::stop_session(state, session.session_id).await;
        }
        state.webrtc_host.shutdown().await?;
        Ok(())
    }
}
