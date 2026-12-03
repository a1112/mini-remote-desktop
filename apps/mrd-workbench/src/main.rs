//! Private diagnostic process. Only the spawning UI owns the command and reply pipes.
mod commands;
use anyhow::{Context, Result};
use mrd_ipc::workbench;
use std::path::PathBuf;

async fn serve(directory: PathBuf) -> Result<()> {
    let state = commands::Workbench::open(directory)?;
    let mut input = tokio::io::stdin();
    let mut output = tokio::io::stdout();
    let (sender, mut receiver) = tokio::sync::mpsc::channel(4);
    let mut reader = tokio::spawn(async move {
        while let Some(command) = workbench::read::<_, commands::Command>(&mut input).await? {
            if sender.send(command).await.is_err() {
                break;
            }
        }
        std::io::Result::Ok(())
    });
    loop {
        tokio::select! {
            biased;
            end = &mut reader => { end??; break; }
            Some(command) = receiver.recv() => {
                let response = tokio::select! {
                    end = &mut reader => { end??; break; }
                    result = commands::execute(&state, command) => result,
                };
                workbench::write(&mut output, &response).await?;
            }
        }
    }
    Ok(())
}

fn main() -> Result<()> {
    let directory = std::env::args_os()
        .nth(1)
        .context("missing telemetry directory")?;
    let runtime = tokio::runtime::Runtime::new()?;
    #[cfg(not(target_os = "macos"))]
    return runtime.block_on(serve(directory.into()));
    #[cfg(target_os = "macos")]
    {
        // Cocoa capture and renderer diagnostics dispatch work to the process main run loop.
        #[link(name = "CoreFoundation", kind = "framework")]
        extern "C" {
            static kCFRunLoopDefaultMode: *const std::ffi::c_void;
            fn CFRunLoopRunInMode(
                mode: *const std::ffi::c_void,
                seconds: f64,
                return_after_source: u8,
            ) -> i32;
        }
        let task = runtime.spawn(serve(directory.into()));
        while !task.is_finished() {
            // kCFRunLoopRunFinished means there are no sources and the call returned immediately.
            if unsafe { CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.05, 0) } == 1 {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
        runtime.block_on(task)?
    }
}
