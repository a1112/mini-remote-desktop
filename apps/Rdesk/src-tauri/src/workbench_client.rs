use mrd_ipc::workbench;
use serde_json::Value;
use std::{
    path::PathBuf,
    process::Stdio,
    sync::{
        atomic::{AtomicU32, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::Mutex,
};

struct Connection {
    child: Child,
    input: ChildStdin,
    output: ChildStdout,
}

pub struct WorkbenchClient {
    executable: PathBuf,
    telemetry_root: PathBuf,
    pid: AtomicU32,
    connection: Mutex<Option<Connection>>,
}

impl WorkbenchClient {
    pub fn new(executable: PathBuf, telemetry_root: PathBuf) -> Self {
        Self {
            executable,
            telemetry_root,
            pid: AtomicU32::new(0),
            connection: Mutex::default(),
        }
    }

    pub fn pid(&self) -> Option<u32> {
        let pid = self.pid.load(Ordering::Acquire);
        (pid != 0).then_some(pid)
    }

    pub async fn call(self: &Arc<Self>, message: Value) -> Result<Value, String> {
        self.dispatch(message, true).await
    }

    pub async fn call_if_running(self: &Arc<Self>, message: Value) -> Result<Value, String> {
        self.dispatch(message, false).await
    }

    async fn dispatch(self: &Arc<Self>, message: Value, launch: bool) -> Result<Value, String> {
        // Finish reading the corresponding response even when the invoking window disappears.
        let client = self.clone();
        tauri::async_runtime::spawn(async move { client.exchange(message, launch).await })
            .await
            .map_err(|e| e.to_string())?
    }

    async fn exchange(&self, message: Value, launch: bool) -> Result<Value, String> {
        let mut slot = self.connection.lock().await;
        if let Some(connection) = slot.as_mut() {
            if connection
                .child
                .try_wait()
                .map_err(|e| e.to_string())?
                .is_some()
            {
                *slot = None;
                self.pid.store(0, Ordering::Release);
            }
        }
        if slot.is_none() {
            if !launch {
                return Ok(Value::Null);
            }
            let mut command = Command::new(&self.executable);
            #[cfg(windows)]
            command.creation_flags(0x08000000); // CREATE_NO_WINDOW
            let mut child = command
                .arg(&self.telemetry_root)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .map_err(|e| format!("start {}: {e}", self.executable.display()))?;
            let input = child.stdin.take().ok_or("missing diagnostic input")?;
            let output = child.stdout.take().ok_or("missing diagnostic output")?;
            self.pid
                .store(child.id().unwrap_or_default(), Ordering::Release);
            *slot = Some(Connection {
                child,
                input,
                output,
            });
        }
        let connection = slot.as_mut().unwrap();
        let result = tokio::time::timeout(Duration::from_secs(120), async {
            workbench::write(&mut connection.input, &message).await?;
            workbench::read::<_, Result<Value, String>>(&mut connection.output)
                .await?
                .ok_or_else(|| {
                    std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "diagnostic process exited",
                    )
                })
        })
        .await;
        match result {
            Ok(Ok(response)) => response,
            failure => {
                self.pid.store(0, Ordering::Release);
                if let Some(mut connection) = slot.take() {
                    let _ = connection.child.kill().await;
                }
                Err(match failure {
                    Ok(Err(error)) => error.to_string(),
                    _ => "diagnostic process timed out".into(),
                })
            }
        }
    }
}
