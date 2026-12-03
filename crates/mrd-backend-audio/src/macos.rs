use anyhow::{Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use mrd_audio::{
    AudioPacket, AudioPlayback, CapturedPacket, PlayoutBuffer, SystemAudioCapture, CHANNELS,
    SAMPLES_PER_PACKET, SAMPLE_RATE,
};
use std::{
    ffi::{c_char, c_void, CStr},
    ptr::NonNull,
    slice,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

pub(super) fn start_capture(stream_id: [u8; 16]) -> Result<SystemAudioCapture> {
    let (tx, packets) = mpsc::sync_channel(8);
    let (stop, stopped) = mpsc::channel();
    let (ready, started) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("mrd-system-audio".into())
        .spawn(move || {
            let result = capture_stream(stream_id, tx);
            match result {
                Ok(stream) => {
                    if ready.send(Ok(())).is_ok() {
                        let _ = stopped.recv();
                    }
                    drop(stream);
                }
                Err(error) => {
                    let _ = ready.send(Err(error.to_string()));
                }
            }
        })?;
    started
        .recv_timeout(Duration::from_secs(10))
        .context("system audio startup timed out")?
        .map_err(anyhow::Error::msg)?;
    Ok(SystemAudioCapture::from_worker(packets, stop))
}

type AudioSamples = unsafe extern "C" fn(*mut c_void, *const f32, *const f32, usize);

unsafe extern "C" {
    fn mrd_system_audio_start(
        samples: AudioSamples,
        context: *mut c_void,
        sample_rate: u32,
        error: *mut c_char,
        error_capacity: usize,
    ) -> *mut c_void;
    fn mrd_system_audio_stop(stream: *mut c_void);
}

struct SampleReceiver {
    stream_id: [u8; 16],
    output: mpsc::SyncSender<CapturedPacket>,
    pending: Mutex<(Vec<i16>, u64)>,
}

struct NativeAudioCapture {
    stream: NonNull<c_void>,
    _receiver: Box<SampleReceiver>,
}

impl Drop for NativeAudioCapture {
    fn drop(&mut self) {
        // The native stop call detaches its callback queue before the receiver is freed.
        unsafe { mrd_system_audio_stop(self.stream.as_ptr()) };
    }
}

fn capture_stream(
    stream_id: [u8; 16],
    output: mpsc::SyncSender<CapturedPacket>,
) -> Result<NativeAudioCapture> {
    let mut receiver = Box::new(SampleReceiver {
        stream_id,
        output,
        pending: Mutex::new((Vec::with_capacity(SAMPLES_PER_PACKET), 0)),
    });
    let mut error = [0; 512];
    let stream = unsafe {
        mrd_system_audio_start(
            on_samples,
            std::ptr::from_mut(receiver.as_mut()).cast(),
            SAMPLE_RATE,
            error.as_mut_ptr(),
            error.len(),
        )
    };
    let stream = NonNull::new(stream).ok_or_else(|| {
        let message = unsafe { CStr::from_ptr(error.as_ptr()) }.to_string_lossy();
        anyhow::Error::msg(message.into_owned())
    })?;
    Ok(NativeAudioCapture {
        stream,
        _receiver: receiver,
    })
}

// The native shim validates the channel layout and holds the sample block
// until this synchronous callback returns.
unsafe extern "C" fn on_samples(
    context: *mut c_void,
    first: *const f32,
    second: *const f32,
    frames: usize,
) {
    let receiver = &*context.cast::<SampleReceiver>();
    let Ok(mut pending) = receiver.pending.try_lock() else {
        return;
    };
    let interleaved = second.is_null();
    let first = slice::from_raw_parts(
        first,
        if interleaved {
            frames * CHANNELS
        } else {
            frames
        },
    );
    let second = if interleaved {
        &[][..]
    } else {
        slice::from_raw_parts(second, frames)
    };
    for frame in 0..frames {
        let channels = if interleaved {
            [first[frame * CHANNELS], first[frame * CHANNELS + 1]]
        } else {
            [first[frame], second[frame]]
        };
        pending.0.extend(channels.map(|value| {
            if value.is_finite() {
                (value.clamp(-1.0, 1.0) * 32767.0).round() as i16
            } else {
                0
            }
        }));
        if pending.0.len() == SAMPLES_PER_PACKET {
            let packet = AudioPacket {
                stream_id: receiver.stream_id,
                sequence: pending.1,
                samples: std::mem::replace(&mut pending.0, Vec::with_capacity(SAMPLES_PER_PACKET)),
            };
            pending.1 = pending.1.saturating_add(1);
            let _ = receiver.output.try_send(CapturedPacket {
                packet,
                captured_at: Instant::now(),
            });
        }
    }
}

pub(super) fn start_playback(expires_at: Instant) -> Result<AudioPlayback> {
    let buffer = Arc::new(Mutex::new(PlayoutBuffer::default()));
    let muted = Arc::new(AtomicBool::new(false));
    let active = Arc::new(AtomicBool::new(true));
    let error = Arc::new(Mutex::new(None));
    let (stop, stopped) = mpsc::channel();
    let (ready, started) = mpsc::sync_channel(1);
    let (b, m, a, e) = (buffer.clone(), muted.clone(), active.clone(), error.clone());
    thread::Builder::new()
        .name("mrd-audio-playback".into())
        .spawn(move || {
            let result = output_stream(b, m, a, e, expires_at);
            match result {
                Ok(stream) => {
                    if ready.send(Ok(())).is_ok() {
                        let _ = stopped.recv();
                    }
                    drop(stream);
                }
                Err(error) => {
                    let _ = ready.send(Err(error.to_string()));
                }
            }
        })?;
    started
        .recv_timeout(Duration::from_secs(5))
        .context("audio playback startup timed out")?
        .map_err(anyhow::Error::msg)?;
    Ok(AudioPlayback::from_worker(
        buffer, muted, active, error, stop,
    ))
}
fn output_stream(
    buffer: Arc<Mutex<PlayoutBuffer>>,
    muted: Arc<AtomicBool>,
    active: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
    expires_at: Instant,
) -> Result<cpal::Stream> {
    let device = cpal::default_host()
        .default_output_device()
        .context("no audio output device")?;
    let config = device
        .supported_output_configs()?
        .find(|range| {
            range.channels() == 2
                && range.sample_format() == cpal::SampleFormat::F32
                && range.min_sample_rate().0 <= SAMPLE_RATE
                && range.max_sample_rate().0 >= SAMPLE_RATE
        })
        .context("audio output requires stereo Float32 at 48 kHz")?
        .with_sample_rate(cpal::SampleRate(SAMPLE_RATE));
    let stream = device.build_output_stream(
        &config.config(),
        move |output: &mut [f32], _| {
            output.fill(0.0);
            let Ok(mut buffer) = buffer.try_lock() else {
                return;
            };
            if !active.load(Ordering::Acquire) || Instant::now() >= expires_at {
                buffer.clear();
                return;
            }
            let muted = muted.load(Ordering::Relaxed);
            for sample in output {
                let value = buffer.next_sample();
                if !muted {
                    *sample = value;
                }
            }
        },
        move |failure| {
            if let Ok(mut error) = error.lock() {
                *error = Some(failure.to_string());
            }
        },
        None,
    )?;
    stream.play()?;
    Ok(stream)
}
