//! Hardware-required, low-latency H.264 High for an explicitly selected stream.
//! One borrowed input stays live until its completion. No sentinel frame is needed.
use super::*;
use std::ptr::NonNull;

type Handle = *mut c_void;
const MAX_AU: usize = 16 * 1024 * 1024;
const REFRESH_INTERVAL_US: u64 = 4_000_000;

unsafe extern "C" {
    fn CVPixelBufferGetPixelFormatType(buffer: Handle) -> u32;
    fn mrd_vt_open_rt_encoder(
        w: i32,
        h: i32,
        fps: u32,
        bitrate: u32,
        proof: *mut i32,
        out: *mut Handle,
    ) -> i32;
    fn mrd_vt_rt_input_buffer(session: Handle, out: *mut Handle) -> i32;
    fn mrd_vt_rt_encode(
        session: Handle,
        pixels: Handle,
        pts: i64,
        fps: u32,
        force: bool,
        actual: *mut i64,
        out: *mut Handle,
    ) -> i32;
    fn mrd_vt_close_rt_encoder(session: Handle);
    fn mrd_vt_open_rt_decoder(format: Handle, w: i32, h: i32, out: *mut Handle) -> i32;
    fn mrd_vt_rt_decode(
        session: Handle,
        format: Handle,
        bytes: *const u8,
        size: usize,
        pts: i64,
        actual: *mut i64,
        out: *mut Handle,
    ) -> i32;
    fn mrd_vt_close_rt_decoder(session: Handle);
    fn CMSampleBufferGetDataBuffer(sample: Handle) -> Handle;
    fn CMSampleBufferGetFormatDescription(sample: Handle) -> Handle;
    fn CMBlockBufferGetDataLength(block: Handle) -> usize;
    fn CMBlockBufferCopyDataBytes(
        block: Handle,
        offset: usize,
        len: usize,
        out: *mut c_void,
    ) -> i32;
    fn CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
        format: Handle,
        index: usize,
        bytes: *mut *const u8,
        len: *mut usize,
        count: *mut usize,
        nal_length_size: *mut i32,
    ) -> i32;
}

fn invalid(reason: &str) -> PipelineError {
    PipelineError::message(reason)
}
fn status(code: i32, operation: &str) -> Result<(), PipelineError> {
    match code {
        -77101 => Err(invalid("VideoToolbox frame callback timed out")),
        -77102 => Err(invalid(
            "VideoToolbox callback dropped a frame or returned no valid PTS",
        )),
        -77103 => Err(invalid(
            "VideoToolbox did not confirm hardware acceleration",
        )),
        _ => check_os_status(code, operation),
    }
}

fn geometry(w: usize, h: usize) -> Result<(), PipelineError> {
    validate_even_dimensions(w, h, "realtime H.264")?;
    if w > 4096 || h > 4096 || w * h > 4096 * 2160 {
        return Err(invalid("unsupported realtime H.264 geometry"));
    }
    Ok(())
}

fn read_sample(sample: Handle, pts: u64) -> Result<EncodedAccessUnit, PipelineError> {
    let block = unsafe { CMSampleBufferGetDataBuffer(sample) };
    let format = unsafe { CMSampleBufferGetFormatDescription(sample) };
    if block.is_null() || format.is_null() {
        return Err(invalid("missing VideoToolbox encoded data"));
    }
    let len = unsafe { CMBlockBufferGetDataLength(block) };
    if !(5..=MAX_AU).contains(&len) {
        return Err(invalid("VideoToolbox access unit size"));
    }
    let mut parameter_count = 0;
    let mut prefix_len = 0;
    status(
        unsafe {
            CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                format,
                0,
                ptr::null_mut(),
                ptr::null_mut(),
                &mut parameter_count,
                &mut prefix_len,
            )
        },
        "read H.264 format",
    )?;
    if prefix_len != 4 || !(2..=32).contains(&parameter_count) {
        return Err(invalid("invalid VideoToolbox H.264 format"));
    }
    let mut bytes = vec![0; len];
    status(
        unsafe { CMBlockBufferCopyDataBytes(block, 0, len, bytes.as_mut_ptr().cast()) },
        "copy H.264 block",
    )?;
    let mut pos = 0;
    let mut key = false;
    while pos < len {
        let header = bytes
            .get_mut(pos..pos + 4)
            .ok_or_else(|| invalid("short AVCC length"))?;
        let n = u32::from_be_bytes((&*header).try_into().unwrap()) as usize;
        if n == 0 || n > len - pos - 4 {
            return Err(invalid("invalid AVCC NAL length"));
        }
        header.copy_from_slice(&[0, 0, 0, 1]);
        key |= bytes[pos + 4] & 31 == 5;
        pos += 4 + n;
    }
    if key {
        let mut idr = Vec::with_capacity(bytes.len() + 128);
        for index in 0..parameter_count {
            let (mut base, mut size) = (ptr::null(), 0);
            status(
                unsafe {
                    CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                        format,
                        index,
                        &mut base,
                        &mut size,
                        ptr::null_mut(),
                        ptr::null_mut(),
                    )
                },
                "copy H.264 parameter set",
            )?;
            if base.is_null() || !(1..=65535).contains(&size) {
                return Err(invalid("invalid H.264 parameter set"));
            }
            append_annex_b_nal(&mut idr, unsafe { slice::from_raw_parts(base, size) });
        }
        idr.append(&mut bytes);
        bytes = idr;
    }
    Ok(EncodedAccessUnit {
        codec: VideoCodec::H264,
        timestamp_us: pts,
        is_keyframe: key,
        bytes,
    })
}

pub struct RealtimeH264Encoder {
    session: NonNull<c_void>,
    width: usize,
    height: usize,
    fps: u32,
    last_pts: Option<u64>,
    last_key: Option<u64>,
    force_key: bool,
    failed: bool,
    proof: &'static str,
}

// This owner serializes submissions. The native callback owns its retained mailbox.
unsafe impl Send for RealtimeH264Encoder {}
impl Drop for RealtimeH264Encoder {
    fn drop(&mut self) {
        unsafe { mrd_vt_close_rt_encoder(self.session.as_ptr()) }
    }
}

impl RealtimeH264Encoder {
    /// Opens a session with hardware required. Reports the strongest available runtime evidence.
    pub fn new(width: usize, height: usize, fps: u32, bitrate: u32) -> Result<Self, PipelineError> {
        geometry(width, height)?;
        if !(1..=240).contains(&fps) || bitrate == 0 {
            return Err(invalid("invalid realtime H.264 rate"));
        }
        let mut raw = ptr::null_mut();
        let mut proof = 0;
        status(
            unsafe {
                mrd_vt_open_rt_encoder(
                    width as i32,
                    height as i32,
                    fps,
                    bitrate,
                    &mut proof,
                    &mut raw,
                )
            },
            "open hardware H.264 encoder",
        )?;
        let session = NonNull::new(raw).ok_or_else(|| invalid("missing hardware encoder"))?;
        let proof = match proof {
            1 => "session_hardware_property",
            2 => "hardware_required_session_created",
            _ => {
                unsafe { mrd_vt_close_rt_encoder(session.as_ptr()) };
                return Err(invalid("missing encoder hardware evidence"));
            }
        };
        Ok(Self {
            session,
            width,
            height,
            fps,
            last_pts: None,
            last_key: None,
            force_key: true,
            failed: false,
            proof,
        })
    }

    pub fn hardware_evidence(&self) -> &'static str {
        self.proof
    }

    pub fn encode_frame(
        &mut self,
        frame: &CapturedFrame,
        force_key: bool,
    ) -> Result<Option<EncodedAccessUnit>, PipelineError> {
        if self.failed {
            return Err(invalid("recreate the failed hardware encoder"));
        }
        if frame.width != self.width
            || frame.height != self.height
            || frame.pixel_format != FramePixelFormat::Nv12
            || self.last_pts.is_some_and(|t| t >= frame.timestamp_us)
        {
            return Err(invalid("invalid hardware encoder input or timestamp"));
        }
        let pts = i64::try_from(frame.timestamp_us)
            .map_err(|_| invalid("capture timestamp out of range"))?;
        let owned;
        let pixels = if let Some(buffer) = frame.macos_cv_pixel_buffer() {
            let raw = buffer.as_ptr();
            if buffer.pixel_format != FramePixelFormat::Nv12
                || unsafe { CVPixelBufferGetPixelFormatType(raw) }
                    != CV_PIXEL_FORMAT_NV12_VIDEO_RANGE
                || unsafe { CVPixelBufferGetWidth(raw) } != self.width
                || unsafe { CVPixelBufferGetHeight(raw) } != self.height
            {
                return Err(invalid("native capture buffer geometry"));
            }
            raw
        } else {
            if frame.data.len() != nv12_len(self.width, self.height)? {
                return Err(invalid("invalid CPU NV12 input"));
            }
            let mut raw = ptr::null_mut();
            status(
                unsafe { mrd_vt_rt_input_buffer(self.session.as_ptr(), &mut raw) },
                "get encoder pool buffer",
            )?;
            owned = CoreFoundationOwned::new(raw, "encoder pool buffer")?;
            let (y, uv) = frame.data.split_at(self.width * self.height);
            copy_nv12_into_pixel_buffer(owned.as_ptr(), self.width, self.height, y, uv)?;
            owned.as_ptr()
        };
        let force = force_key
            || self.force_key
            || self
                .last_key
                .is_none_or(|t| frame.timestamp_us - t >= REFRESH_INTERVAL_US);
        let (mut actual, mut raw) = (-1, ptr::null_mut());
        // If submit, callback or serialization fails, a subsequent delta could depend on invisible pixels.
        self.failed = true;
        let code = unsafe {
            mrd_vt_rt_encode(
                self.session.as_ptr(),
                pixels,
                pts,
                self.fps,
                force,
                &mut actual,
                &mut raw,
            )
        };
        if code == -77104 {
            // The platform explicitly dropped this input during rate control. No unseen
            // reference was emitted. Request the key again if it was dropped.
            self.last_pts = Some(frame.timestamp_us);
            self.force_key = force;
            self.failed = false;
            return Ok(None);
        }
        status(code, "submit hardware H.264")?;
        let sample = CoreFoundationOwned::new(raw, "encoded hardware sample")?;
        if actual != pts {
            return Err(invalid("native encoder callback PTS mismatch"));
        }
        let unit = read_sample(sample.as_ptr(), actual as u64)?;
        if force && !unit.is_keyframe {
            return Err(invalid("native encoder did not produce the requested IDR"));
        }
        if unit.is_keyframe {
            self.last_key = Some(unit.timestamp_us);
        }
        self.last_pts = Some(unit.timestamp_us);
        self.force_key = false;
        self.failed = false;
        Ok(Some(unit))
    }
}

impl VideoEncoder for RealtimeH264Encoder {
    fn input_memory_kind(&self) -> FrameMemoryKind {
        FrameMemoryKind::MacosCvPixelBuffer
    }
    fn request_keyframe(&mut self) {
        self.force_key = true;
    }
    fn encode(&mut self, frame: &CapturedFrame) -> Result<Vec<EncodedAccessUnit>, PipelineError> {
        Ok(self.encode_frame(frame, false)?.into_iter().collect())
    }
}

struct DecodeSession {
    session: NonNull<c_void>,
    format: CoreFoundationOwned,
    sps: Vec<u8>,
    pps: Vec<u8>,
}
impl Drop for DecodeSession {
    fn drop(&mut self) {
        unsafe { mrd_vt_close_rt_decoder(self.session.as_ptr()) }
    }
}

// A decoder session is owned by one stream, used only through &mut self.
unsafe impl Send for DecodeSession {}
pub struct RealtimeH264Decoder {
    width: usize,
    height: usize,
    active: Option<DecodeSession>,
    last_pts: Option<u64>,
}
impl RealtimeH264Decoder {
    pub fn new(width: usize, height: usize) -> Result<Self, PipelineError> {
        geometry(width, height)?;
        Ok(Self {
            width,
            height,
            active: None,
            last_pts: None,
        })
    }

    /// True only after the native decompression session opened and attested its hardware property.
    pub fn hardware_session_active(&self) -> bool {
        self.active.is_some()
    }

    pub fn decode_frame(
        &mut self,
        bytes: &[u8],
        timestamp_us: u64,
        require_idr: bool,
    ) -> Result<CoreDecodedFrame, PipelineError> {
        if bytes.len() > MAX_AU || self.last_pts.is_some_and(|p| timestamp_us <= p) {
            return Err(invalid("invalid hardware AU length or timestamp"));
        }
        let pts =
            i64::try_from(timestamp_us).map_err(|_| invalid("capture timestamp out of range"))?;
        let (mut sps, mut pps, mut key) = (None, None, false);
        let mut avcc = Vec::with_capacity(bytes.len());
        for nal in access_unit_nals(bytes)? {
            let header = nal.first().ok_or_else(|| invalid("empty H.264 NAL unit"))?;
            match header & 31 {
                7 => {
                    if nal.get(1) != Some(&100) {
                        return Err(invalid("negotiated H.264 High profile required"));
                    }
                    sps = Some(nal);
                }
                8 => pps = Some(nal),
                9 => {}
                kind => {
                    key |= kind == 5;
                    append_avcc_nal(&mut avcc, nal)?;
                }
            }
        }
        if avcc.is_empty()
            || ((require_idr || self.active.is_none()) && (!key || sps.is_none() || pps.is_none()))
        {
            return Err(invalid(
                "independent H.264 IDR with parameter sets required",
            ));
        }
        let changed = self
            .active
            .as_ref()
            .is_none_or(|s| sps.is_some_and(|v| v != s.sps) || pps.is_some_and(|v| v != s.pps));
        if changed {
            let (Some(sps), Some(pps)) = (sps, pps) else {
                return Err(invalid("incomplete H.264 format change"));
            };
            if !key {
                return Err(invalid("H.264 format change requires IDR"));
            }
            let format = CoreFoundationOwned::new(
                create_h264_format_description(sps, pps)?,
                "H.264 format",
            )?;
            let mut raw = ptr::null_mut();
            status(
                unsafe {
                    mrd_vt_open_rt_decoder(
                        format.as_ptr(),
                        self.width as i32,
                        self.height as i32,
                        &mut raw,
                    )
                },
                "open hardware H.264 decoder",
            )?;
            let session = NonNull::new(raw).ok_or_else(|| invalid("missing hardware decoder"))?;
            self.active = Some(DecodeSession {
                session,
                format,
                sps: sps.to_vec(),
                pps: pps.to_vec(),
            });
        }
        let session = self.active.as_ref().unwrap();
        let (mut actual, mut raw) = (-1, ptr::null_mut());
        let code = unsafe {
            mrd_vt_rt_decode(
                session.session.as_ptr(),
                session.format.as_ptr(),
                avcc.as_ptr(),
                avcc.len(),
                pts,
                &mut actual,
                &mut raw,
            )
        };
        if let Err(error) = status(code, "submit hardware decode") {
            self.active = None;
            return Err(error);
        }
        if raw.is_null() {
            self.active = None;
            return Err(invalid("missing hardware output buffer"));
        }
        let width = unsafe { CVPixelBufferGetWidth(raw) };
        let height = unsafe { CVPixelBufferGetHeight(raw) };
        let retained = VideoToolboxPixelBufferFrame::from_retained(raw, width, height)?;
        if actual != pts
            || (width, height) != (self.width, self.height)
            || unsafe { CVPixelBufferGetPixelFormatType(raw) } != CV_PIXEL_FORMAT_NV12_VIDEO_RANGE
        {
            self.active = None;
            return Err(invalid(
                "native decoder output format, geometry or PTS mismatch",
            ));
        }
        let mut frame = vt_pixel_buffer_to_core(&retained)?;
        frame.timestamp_us = actual as u64;
        self.last_pts = Some(frame.timestamp_us);
        Ok(frame)
    }
}
