use crate::{AudioPacket, PlayoutBuffer};
use anyhow::Result;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    time::Instant,
};

/// Platform audio factories. Audio transport, leases and grant deadlines stay
/// under resident session ownership.
#[derive(Clone, Copy)]
pub struct AudioCapability {
    pub system_audio_supported: bool,
    pub start_capture: fn([u8; 16]) -> Result<SystemAudioCapture>,
    pub start_playback: fn(Instant) -> Result<AudioPlayback>,
}

// This table is exchanged only between official artifacts from the same build epoch.
unsafe impl mrd_plugin_api::CapabilityTable for AudioCapability {
    const ID: &'static str = "audio";
    const ROLE: u32 = mrd_plugin_api::AUDIO;
}

pub struct CapturedPacket {
    pub packet: AudioPacket,
    pub captured_at: Instant,
}

pub struct SystemAudioCapture {
    pub packets: mpsc::Receiver<CapturedPacket>,
    stop: mpsc::Sender<()>,
}

impl SystemAudioCapture {
    pub fn from_worker(packets: mpsc::Receiver<CapturedPacket>, stop: mpsc::Sender<()>) -> Self {
        Self { packets, stop }
    }
}

impl Drop for SystemAudioCapture {
    fn drop(&mut self) {
        let _ = self.stop.send(());
    }
}

pub struct AudioPlayback {
    pub buffer: Arc<Mutex<PlayoutBuffer>>,
    pub muted: Arc<AtomicBool>,
    pub error: Arc<Mutex<Option<String>>>,
    pub active: Arc<AtomicBool>,
    stop: mpsc::Sender<()>,
}

impl AudioPlayback {
    pub fn from_worker(
        buffer: Arc<Mutex<PlayoutBuffer>>,
        muted: Arc<AtomicBool>,
        active: Arc<AtomicBool>,
        error: Arc<Mutex<Option<String>>>,
        stop: mpsc::Sender<()>,
    ) -> Self {
        Self {
            buffer,
            muted,
            error,
            active,
            stop,
        }
    }
}

impl Drop for AudioPlayback {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Release);
        let _ = self.stop.send(());
    }
}
