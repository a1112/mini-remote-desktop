use bytes::{Buf, BufMut, Bytes, BytesMut};
use ring::digest;
use std::{
    collections::{BTreeMap, HashMap},
    net::SocketAddr,
    time::{Duration, Instant},
};
use thiserror::Error;

/// Independent, persistent QUIC streams used by the session transport mux.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuinnReliableLane {
    Video,
    Control,
    Bulk,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuicTransportMetadata {
    pub transport: &'static str,
    pub local_addr: SocketAddr,
    pub peer_addr: SocketAddr,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuinnServerBootstrap {
    pub transport: &'static str,
    pub listen_addr: SocketAddr,
    pub server_name: String,
    pub cert_der: Vec<u8>,
}

impl QuinnServerBootstrap {
    /// SHA-256 commitment to the exact ephemeral leaf certificate used by this listener.
    pub fn certificate_fingerprint_sha256(&self) -> [u8; 32] {
        certificate_fingerprint_sha256(&self.cert_der)
    }
}

/// Computes a stable SHA-256 commitment for an encoded X.509 certificate.
pub fn certificate_fingerprint_sha256(cert_der: &[u8]) -> [u8; 32] {
    let mut fingerprint = [0_u8; 32];
    fingerprint.copy_from_slice(digest::digest(&digest::SHA256, cert_der).as_ref());
    fingerprint
}

pub const QUIC_AU_FRAGMENT_HEADER_LEN: usize = 17;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuicAuFrame {
    pub frame_id: u32,
    pub timestamp_us: u64,
    pub is_keyframe: bool,
    pub payload: Bytes,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuicAuFragment {
    pub frame_id: u32,
    pub timestamp_us: u64,
    pub is_keyframe: bool,
    pub fragment_index: u16,
    pub fragment_count: u16,
    pub payload: Bytes,
}

impl QuicAuFragment {
    pub fn encode(&self) -> Bytes {
        self.encode_with_payload(&self.payload)
    }

    fn encode_with_payload(&self, payload: &[u8]) -> Bytes {
        let mut buffer = BytesMut::with_capacity(QUIC_AU_FRAGMENT_HEADER_LEN + payload.len());
        buffer.put_u32_le(self.frame_id);
        buffer.put_u64_le(self.timestamp_us);
        buffer.put_u8(u8::from(self.is_keyframe));
        buffer.put_u16_le(self.fragment_index);
        buffer.put_u16_le(self.fragment_count);
        buffer.extend_from_slice(payload);
        buffer.freeze()
    }

    pub fn decode(datagram: &[u8]) -> Result<Self, QuinnTransportError> {
        let mut fragment = Self::decode_header(datagram)?;
        fragment.payload = Bytes::copy_from_slice(&datagram[QUIC_AU_FRAGMENT_HEADER_LEN..]);
        Ok(fragment)
    }

    /// Decode a datagram while retaining its payload allocation.
    pub fn decode_owned(datagram: Bytes) -> Result<Self, QuinnTransportError> {
        let mut fragment = Self::decode_header(&datagram)?;
        fragment.payload = datagram.slice(QUIC_AU_FRAGMENT_HEADER_LEN..);
        Ok(fragment)
    }

    fn decode_header(datagram: &[u8]) -> Result<Self, QuinnTransportError> {
        if datagram.len() < QUIC_AU_FRAGMENT_HEADER_LEN {
            return Err(QuinnTransportError::Message("datagram too small".into()));
        }
        let mut bytes = datagram;
        let frame_id = bytes.get_u32_le();
        let timestamp_us = bytes.get_u64_le();
        let is_keyframe = bytes.get_u8() != 0;
        let fragment_index = bytes.get_u16_le();
        let fragment_count = bytes.get_u16_le();
        if fragment_count == 0 {
            return Err(QuinnTransportError::Message(
                "fragment_count must be non-zero".into(),
            ));
        }
        if fragment_index >= fragment_count {
            return Err(QuinnTransportError::Message(
                "fragment_index out of range".into(),
            ));
        }
        Ok(Self {
            frame_id,
            timestamp_us,
            is_keyframe,
            fragment_index,
            fragment_count,
            payload: Bytes::new(),
        })
    }
}

pub fn fragment_access_unit(
    frame_id: u32,
    timestamp_us: u64,
    is_keyframe: bool,
    payload: &[u8],
    max_datagram_size: usize,
) -> Result<Vec<Bytes>, QuinnTransportError> {
    if max_datagram_size <= QUIC_AU_FRAGMENT_HEADER_LEN {
        return Err(QuinnTransportError::Message(
            "max_datagram_size too small for fragment header".into(),
        ));
    }
    let max_fragment_payload = max_datagram_size - QUIC_AU_FRAGMENT_HEADER_LEN;
    let fragment_count = payload.len().div_ceil(max_fragment_payload).max(1);
    if fragment_count > u16::MAX as usize {
        return Err(QuinnTransportError::Message(
            "fragment_count exceeds u16 range".into(),
        ));
    }

    let mut fragments = Vec::with_capacity(fragment_count);
    for (fragment_index, chunk) in payload.chunks(max_fragment_payload).enumerate() {
        fragments.push(
            QuicAuFragment {
                frame_id,
                timestamp_us,
                is_keyframe,
                fragment_index: fragment_index as u16,
                fragment_count: fragment_count as u16,
                payload: Bytes::new(),
            }
            .encode_with_payload(chunk),
        );
    }
    if fragments.is_empty() {
        fragments.push(
            QuicAuFragment {
                frame_id,
                timestamp_us,
                is_keyframe,
                fragment_index: 0,
                fragment_count: 1,
                payload: Bytes::new(),
            }
            .encode(),
        );
    }
    Ok(fragments)
}

pub const QUIC_MEDIA_V3_MAGIC: u32 = 0x3344_524d;
pub const QUIC_MEDIA_V3_VERSION: u8 = 3;
pub const QUIC_MEDIA_V3_FRAGMENT_HEADER_LEN: usize = 32;
pub const QUIC_MEDIA_V3_FLAG_KEYFRAME: u8 = 0x01;

pub fn is_quic_media_v3_datagram(datagram: &[u8]) -> bool {
    if datagram.len() < QUIC_MEDIA_V3_FRAGMENT_HEADER_LEN {
        return false;
    }
    let magic = u32::from_le_bytes(datagram[0..4].try_into().unwrap());
    let version = datagram[4];
    magic == QUIC_MEDIA_V3_MAGIC && version == QUIC_MEDIA_V3_VERSION
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum QuicMediaPayloadType {
    AccessUnit = 1,
    Probe = 2,
    Control = 3,
}

impl QuicMediaPayloadType {
    fn decode(value: u8) -> Result<Self, QuinnTransportError> {
        match value {
            1 => Ok(Self::AccessUnit),
            2 => Ok(Self::Probe),
            3 => Ok(Self::Control),
            _ => Err(QuinnTransportError::Message(format!(
                "unknown media v3 payload type {value}"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum QuicMediaCodec {
    None = 0,
    H264 = 1,
    Hevc = 2,
    Av1 = 3,
}

impl QuicMediaCodec {
    fn decode(value: u8) -> Result<Self, QuinnTransportError> {
        match value {
            0 => Ok(Self::None),
            1 => Ok(Self::H264),
            2 => Ok(Self::Hevc),
            3 => Ok(Self::Av1),
            _ => Err(QuinnTransportError::Message(format!(
                "unknown media v3 codec {value}"
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuicMediaFrame {
    pub payload_type: QuicMediaPayloadType,
    pub codec: QuicMediaCodec,
    pub profile_id: u32,
    pub frame_id: u32,
    pub timestamp_us: u64,
    pub flags: u8,
    pub payload: Bytes,
}

impl QuicMediaFrame {
    pub fn is_keyframe(&self) -> bool {
        self.flags & QUIC_MEDIA_V3_FLAG_KEYFRAME != 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuicMediaFragment {
    pub payload_type: QuicMediaPayloadType,
    pub codec: QuicMediaCodec,
    pub profile_id: u32,
    pub frame_id: u32,
    pub timestamp_us: u64,
    pub flags: u8,
    pub fragment_index: u16,
    pub fragment_count: u16,
    pub payload: Bytes,
}

impl QuicMediaFragment {
    pub fn encode(&self) -> Bytes {
        self.encode_with_payload(&self.payload)
    }

    fn encode_with_payload(&self, payload: &[u8]) -> Bytes {
        let mut buffer = BytesMut::with_capacity(QUIC_MEDIA_V3_FRAGMENT_HEADER_LEN + payload.len());
        buffer.put_u32_le(QUIC_MEDIA_V3_MAGIC);
        buffer.put_u8(QUIC_MEDIA_V3_VERSION);
        buffer.put_u8(self.payload_type as u8);
        buffer.put_u8(self.codec as u8);
        buffer.put_u8(self.flags);
        buffer.put_u32_le(self.profile_id);
        buffer.put_u32_le(self.frame_id);
        buffer.put_u64_le(self.timestamp_us);
        buffer.put_u16_le(self.fragment_index);
        buffer.put_u16_le(self.fragment_count);
        buffer.put_u32_le(payload.len() as u32);
        buffer.extend_from_slice(payload);
        buffer.freeze()
    }

    pub fn decode(datagram: &[u8]) -> Result<Self, QuinnTransportError> {
        let mut fragment = Self::decode_header(datagram)?;
        fragment.payload = Bytes::copy_from_slice(&datagram[QUIC_MEDIA_V3_FRAGMENT_HEADER_LEN..]);
        Ok(fragment)
    }

    /// Decode a datagram while retaining its payload allocation.
    pub fn decode_owned(datagram: Bytes) -> Result<Self, QuinnTransportError> {
        let mut fragment = Self::decode_header(&datagram)?;
        fragment.payload = datagram.slice(QUIC_MEDIA_V3_FRAGMENT_HEADER_LEN..);
        Ok(fragment)
    }

    fn decode_header(datagram: &[u8]) -> Result<Self, QuinnTransportError> {
        if datagram.len() < QUIC_MEDIA_V3_FRAGMENT_HEADER_LEN {
            return Err(QuinnTransportError::Message(
                "media v3 datagram too small".into(),
            ));
        }
        let mut bytes = datagram;
        let magic = bytes.get_u32_le();
        if magic != QUIC_MEDIA_V3_MAGIC {
            return Err(QuinnTransportError::Message(
                "invalid media v3 magic".into(),
            ));
        }
        let version = bytes.get_u8();
        if version != QUIC_MEDIA_V3_VERSION {
            return Err(QuinnTransportError::Message(format!(
                "unsupported media v3 version {version}"
            )));
        }
        let payload_type = QuicMediaPayloadType::decode(bytes.get_u8())?;
        let codec = QuicMediaCodec::decode(bytes.get_u8())?;
        let flags = bytes.get_u8();
        let profile_id = bytes.get_u32_le();
        let frame_id = bytes.get_u32_le();
        let timestamp_us = bytes.get_u64_le();
        let fragment_index = bytes.get_u16_le();
        let fragment_count = bytes.get_u16_le();
        let payload_len = bytes.get_u32_le() as usize;
        if fragment_count == 0 {
            return Err(QuinnTransportError::Message(
                "media v3 fragment_count must be non-zero".into(),
            ));
        }
        if fragment_index >= fragment_count {
            return Err(QuinnTransportError::Message(
                "media v3 fragment_index out of range".into(),
            ));
        }
        if payload_len != bytes.remaining() {
            return Err(QuinnTransportError::Message(
                "media v3 payload length mismatch".into(),
            ));
        }
        Ok(Self {
            payload_type,
            codec,
            profile_id,
            frame_id,
            timestamp_us,
            flags,
            fragment_index,
            fragment_count,
            payload: Bytes::new(),
        })
    }
}

#[allow(clippy::too_many_arguments)]
pub fn fragment_media_payload_v3(
    payload_type: QuicMediaPayloadType,
    codec: QuicMediaCodec,
    profile_id: u32,
    frame_id: u32,
    timestamp_us: u64,
    is_keyframe: bool,
    payload: &[u8],
    max_datagram_size: usize,
) -> Result<Vec<Bytes>, QuinnTransportError> {
    if max_datagram_size <= QUIC_MEDIA_V3_FRAGMENT_HEADER_LEN {
        return Err(QuinnTransportError::Message(
            "max_datagram_size too small for media v3 fragment header".into(),
        ));
    }
    let max_fragment_payload = max_datagram_size - QUIC_MEDIA_V3_FRAGMENT_HEADER_LEN;
    let fragment_count = payload.len().div_ceil(max_fragment_payload).max(1);
    if fragment_count > u16::MAX as usize {
        return Err(QuinnTransportError::Message(
            "media v3 fragment_count exceeds u16 range".into(),
        ));
    }

    let flags = if is_keyframe {
        QUIC_MEDIA_V3_FLAG_KEYFRAME
    } else {
        0
    };
    let mut fragments = Vec::with_capacity(fragment_count);
    for (fragment_index, chunk) in payload.chunks(max_fragment_payload).enumerate() {
        fragments.push(
            QuicMediaFragment {
                payload_type,
                codec,
                profile_id,
                frame_id,
                timestamp_us,
                flags,
                fragment_index: fragment_index as u16,
                fragment_count: fragment_count as u16,
                payload: Bytes::new(),
            }
            .encode_with_payload(chunk),
        );
    }
    if fragments.is_empty() {
        fragments.push(
            QuicMediaFragment {
                payload_type,
                codec,
                profile_id,
                frame_id,
                timestamp_us,
                flags,
                fragment_index: 0,
                fragment_count: 1,
                payload: Bytes::new(),
            }
            .encode(),
        );
    }
    Ok(fragments)
}

#[derive(Debug, Default)]
pub struct QuicMediaReassembler {
    config: QuicAuReassemblerConfig,
    stats: QuicAuReassemblerStats,
    pending: HashMap<u32, PendingMediaFrame>,
    max_frame_bytes: Option<usize>,
    max_total_bytes: Option<usize>,
}

#[derive(Debug)]
struct PendingMediaFrame {
    payload_type: QuicMediaPayloadType,
    codec: QuicMediaCodec,
    profile_id: u32,
    timestamp_us: u64,
    flags: u8,
    fragment_count: u16,
    created_at: Instant,
    updated_at: Instant,
    fragments: BTreeMap<u16, Bytes>,
}

impl QuicMediaReassembler {
    pub fn new(config: QuicAuReassemblerConfig) -> Self {
        Self {
            config,
            stats: QuicAuReassemblerStats::default(),
            pending: HashMap::new(),
            max_frame_bytes: None,
            max_total_bytes: None,
        }
    }

    /// Bound bytes retained for any one incomplete frame.
    pub fn with_max_frame_bytes(mut self, max_frame_bytes: usize) -> Self {
        self.max_frame_bytes = Some(max_frame_bytes.max(1));
        self
    }

    /// Bound bytes retained across all incomplete frames.
    pub fn with_max_total_bytes(mut self, max_total_bytes: usize) -> Self {
        self.max_total_bytes = Some(max_total_bytes.max(1));
        self
    }

    pub fn stats(&self) -> QuicAuReassemblerStats {
        let mut stats = self.stats;
        stats.pending_frames = self.pending.len() as u64;
        stats.pending_bytes = self.pending_bytes() as u64;
        stats
    }

    pub fn prune_expired(&mut self) {
        let now = Instant::now();
        self.prune_expired_at(now);
        self.enforce_pending_limit();
    }

    pub fn push_datagram(
        &mut self,
        datagram: &[u8],
    ) -> Result<Option<QuicMediaFrame>, QuinnTransportError> {
        self.push_fragment(QuicMediaFragment::decode(datagram))
    }

    /// Retain incoming datagram storage until multi-fragment reassembly is needed.
    pub fn push_datagram_owned(
        &mut self,
        datagram: Bytes,
    ) -> Result<Option<QuicMediaFrame>, QuinnTransportError> {
        self.push_fragment(QuicMediaFragment::decode_owned(datagram))
    }

    fn push_fragment(
        &mut self,
        fragment: Result<QuicMediaFragment, QuinnTransportError>,
    ) -> Result<Option<QuicMediaFrame>, QuinnTransportError> {
        let now = Instant::now();
        self.prune_expired_at(now);
        let fragment = match fragment {
            Ok(fragment) => fragment,
            Err(error) => {
                self.stats.rejected_fragments = self.stats.rejected_fragments.saturating_add(1);
                return Err(error);
            }
        };
        if let Some(existing) = self.pending.get(&fragment.frame_id) {
            if existing.fragments.contains_key(&fragment.fragment_index) {
                self.stats.duplicate_fragments = self.stats.duplicate_fragments.saturating_add(1);
                return Ok(None);
            }
            if self.max_frame_bytes.is_some_and(|limit| {
                existing
                    .fragments
                    .values()
                    .map(|chunk| chunk.len())
                    .sum::<usize>()
                    .saturating_add(fragment.payload.len())
                    > limit
            }) {
                self.pending.remove(&fragment.frame_id);
                self.stats.rejected_fragments = self.stats.rejected_fragments.saturating_add(1);
                return Err(QuinnTransportError::Message(
                    "media v3 frame exceeds configured reassembly byte limit".into(),
                ));
            }
        } else if self
            .max_frame_bytes
            .is_some_and(|limit| fragment.payload.len() > limit)
        {
            self.stats.rejected_fragments = self.stats.rejected_fragments.saturating_add(1);
            return Err(QuinnTransportError::Message(
                "media v3 frame exceeds configured reassembly byte limit".into(),
            ));
        }
        {
            let entry =
                self.pending
                    .entry(fragment.frame_id)
                    .or_insert_with(|| PendingMediaFrame {
                        payload_type: fragment.payload_type,
                        codec: fragment.codec,
                        profile_id: fragment.profile_id,
                        timestamp_us: fragment.timestamp_us,
                        flags: fragment.flags,
                        fragment_count: fragment.fragment_count,
                        created_at: now,
                        updated_at: now,
                        fragments: BTreeMap::new(),
                    });

            if entry.payload_type != fragment.payload_type
                || entry.codec != fragment.codec
                || entry.profile_id != fragment.profile_id
                || entry.timestamp_us != fragment.timestamp_us
                || entry.flags != fragment.flags
                || entry.fragment_count != fragment.fragment_count
            {
                self.pending.remove(&fragment.frame_id);
                self.stats.rejected_fragments = self.stats.rejected_fragments.saturating_add(1);
                return Err(QuinnTransportError::Message(
                    "inconsistent media v3 fragment metadata for frame".into(),
                ));
            }

            entry.updated_at = now;
            entry
                .fragments
                .insert(fragment.fragment_index, fragment.payload);
        }
        self.enforce_pending_limit();

        if !self.pending.contains_key(&fragment.frame_id) {
            return Ok(None);
        }

        if self.pending[&fragment.frame_id].fragments.len()
            != self.pending[&fragment.frame_id].fragment_count as usize
        {
            return Ok(None);
        }

        let completed = self
            .pending
            .remove(&fragment.frame_id)
            .expect("pending media frame exists");
        let payload = if completed.fragment_count == 1 {
            completed
                .fragments
                .into_values()
                .next()
                .expect("completed single media fragment")
        } else {
            let total_len = completed
                .fragments
                .values()
                .map(|chunk| chunk.len())
                .sum::<usize>();
            let mut payload = BytesMut::with_capacity(total_len);
            for index in 0..completed.fragment_count {
                let chunk = completed.fragments.get(&index).ok_or_else(|| {
                    QuinnTransportError::Message(
                        "missing media v3 fragment during reassembly".into(),
                    )
                })?;
                payload.extend_from_slice(chunk);
            }
            payload.freeze()
        };
        self.stats.completed_frames = self.stats.completed_frames.saturating_add(1);
        Ok(Some(QuicMediaFrame {
            payload_type: completed.payload_type,
            codec: completed.codec,
            profile_id: completed.profile_id,
            frame_id: fragment.frame_id,
            timestamp_us: completed.timestamp_us,
            flags: completed.flags,
            payload,
        }))
    }

    pub fn prune_expired_at(&mut self, now: Instant) {
        let timeout = self.config.frame_timeout;
        if timeout.is_zero() {
            return;
        }
        let mut expired = Vec::new();
        for (frame_id, pending) in &self.pending {
            if now.saturating_duration_since(pending.updated_at) >= timeout {
                expired.push(*frame_id);
            }
        }
        for frame_id in expired {
            if self.pending.remove(&frame_id).is_some() {
                self.stats.expired_frames = self.stats.expired_frames.saturating_add(1);
            }
        }
    }

    fn enforce_pending_limit(&mut self) {
        while self.pending.len() > self.config.max_pending_frames.max(1)
            || self
                .max_total_bytes
                .is_some_and(|limit| self.pending_bytes() > limit)
        {
            let Some(oldest_frame_id) = self
                .pending
                .iter()
                .min_by_key(|(_, pending)| pending.created_at)
                .map(|(frame_id, _)| *frame_id)
            else {
                break;
            };
            if self.pending.remove(&oldest_frame_id).is_some() {
                self.stats.evicted_frames = self.stats.evicted_frames.saturating_add(1);
            }
        }
    }

    fn pending_bytes(&self) -> usize {
        self.pending
            .values()
            .flat_map(|frame| frame.fragments.values())
            .fold(0_usize, |total, chunk| total.saturating_add(chunk.len()))
    }
}

#[derive(Debug, Default)]
pub struct QuicAuReassembler {
    config: QuicAuReassemblerConfig,
    stats: QuicAuReassemblerStats,
    pending: HashMap<u32, PendingFrame>,
    max_frame_bytes: Option<usize>,
    max_total_bytes: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuicAuReassemblerConfig {
    pub frame_timeout: Duration,
    pub max_pending_frames: usize,
}

impl Default for QuicAuReassemblerConfig {
    fn default() -> Self {
        Self {
            frame_timeout: Duration::from_millis(250),
            max_pending_frames: 64,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct QuicAuReassemblerStats {
    pub completed_frames: u64,
    pub expired_frames: u64,
    pub evicted_frames: u64,
    pub duplicate_fragments: u64,
    pub rejected_fragments: u64,
    pub pending_frames: u64,
    pub pending_bytes: u64,
}

#[derive(Debug)]
struct PendingFrame {
    timestamp_us: u64,
    is_keyframe: bool,
    fragment_count: u16,
    created_at: Instant,
    updated_at: Instant,
    fragments: BTreeMap<u16, Bytes>,
}

impl QuicAuReassembler {
    pub fn new(config: QuicAuReassemblerConfig) -> Self {
        Self {
            config,
            stats: QuicAuReassemblerStats::default(),
            pending: HashMap::new(),
            max_frame_bytes: None,
            max_total_bytes: None,
        }
    }

    /// Bound bytes retained for any one incomplete legacy access unit.
    pub fn with_max_frame_bytes(mut self, max_frame_bytes: usize) -> Self {
        self.max_frame_bytes = Some(max_frame_bytes.max(1));
        self
    }

    /// Bound bytes retained across all incomplete legacy access units.
    pub fn with_max_total_bytes(mut self, max_total_bytes: usize) -> Self {
        self.max_total_bytes = Some(max_total_bytes.max(1));
        self
    }

    pub fn stats(&self) -> QuicAuReassemblerStats {
        let mut stats = self.stats;
        stats.pending_frames = self.pending.len() as u64;
        stats.pending_bytes = self
            .pending
            .values()
            .flat_map(|frame| frame.fragments.values())
            .fold(0_u64, |total, chunk| {
                total.saturating_add(chunk.len() as u64)
            });
        stats
    }

    pub fn prune_expired(&mut self) {
        let now = Instant::now();
        self.prune_expired_at(now);
        self.enforce_pending_limit();
    }

    pub fn push_datagram(
        &mut self,
        datagram: &[u8],
    ) -> Result<Option<QuicAuFrame>, QuinnTransportError> {
        self.push_fragment(QuicAuFragment::decode(datagram))
    }

    /// Retain incoming datagram storage until multi-fragment reassembly is needed.
    pub fn push_datagram_owned(
        &mut self,
        datagram: Bytes,
    ) -> Result<Option<QuicAuFrame>, QuinnTransportError> {
        self.push_fragment(QuicAuFragment::decode_owned(datagram))
    }

    fn push_fragment(
        &mut self,
        fragment: Result<QuicAuFragment, QuinnTransportError>,
    ) -> Result<Option<QuicAuFrame>, QuinnTransportError> {
        let now = Instant::now();
        self.prune_expired_at(now);
        let fragment = fragment?;
        {
            let entry = self
                .pending
                .entry(fragment.frame_id)
                .or_insert_with(|| PendingFrame {
                    timestamp_us: fragment.timestamp_us,
                    is_keyframe: fragment.is_keyframe,
                    fragment_count: fragment.fragment_count,
                    created_at: now,
                    updated_at: now,
                    fragments: BTreeMap::new(),
                });

            if entry.timestamp_us != fragment.timestamp_us
                || entry.is_keyframe != fragment.is_keyframe
                || entry.fragment_count != fragment.fragment_count
            {
                self.pending.remove(&fragment.frame_id);
                self.stats.rejected_fragments = self.stats.rejected_fragments.saturating_add(1);
                return Err(QuinnTransportError::Message(
                    "inconsistent fragment metadata for frame".into(),
                ));
            }

            entry.updated_at = now;
            if entry.fragments.contains_key(&fragment.fragment_index) {
                self.stats.duplicate_fragments = self.stats.duplicate_fragments.saturating_add(1);
                return Ok(None);
            }
            entry
                .fragments
                .insert(fragment.fragment_index, fragment.payload);
        }
        if self.max_frame_bytes.is_some_and(|limit| {
            self.pending[&fragment.frame_id]
                .fragments
                .values()
                .fold(0_usize, |total, chunk| total.saturating_add(chunk.len()))
                > limit
        }) {
            self.pending.remove(&fragment.frame_id);
            self.stats.rejected_fragments = self.stats.rejected_fragments.saturating_add(1);
            return Err(QuinnTransportError::Message(
                "legacy frame exceeds configured reassembly byte limit".into(),
            ));
        }
        self.enforce_pending_limit();

        if !self.pending.contains_key(&fragment.frame_id) {
            return Ok(None);
        }

        if self.pending[&fragment.frame_id].fragments.len()
            != self.pending[&fragment.frame_id].fragment_count as usize
        {
            return Ok(None);
        }

        let completed = self
            .pending
            .remove(&fragment.frame_id)
            .expect("pending frame exists");
        let payload = if completed.fragment_count == 1 {
            completed
                .fragments
                .into_values()
                .next()
                .expect("completed single legacy fragment")
        } else {
            let total_len = completed
                .fragments
                .values()
                .map(|chunk| chunk.len())
                .sum::<usize>();
            let mut payload = BytesMut::with_capacity(total_len);
            for index in 0..completed.fragment_count {
                let chunk = completed.fragments.get(&index).ok_or_else(|| {
                    QuinnTransportError::Message("missing fragment during reassembly".into())
                })?;
                payload.extend_from_slice(chunk);
            }
            payload.freeze()
        };
        self.stats.completed_frames = self.stats.completed_frames.saturating_add(1);
        Ok(Some(QuicAuFrame {
            frame_id: fragment.frame_id,
            timestamp_us: completed.timestamp_us,
            is_keyframe: completed.is_keyframe,
            payload,
        }))
    }

    pub fn prune_expired_at(&mut self, now: Instant) {
        let timeout = self.config.frame_timeout;
        if timeout.is_zero() {
            return;
        }
        let mut expired = Vec::new();
        for (frame_id, pending) in &self.pending {
            if now.saturating_duration_since(pending.updated_at) >= timeout {
                expired.push(*frame_id);
            }
        }
        for frame_id in expired {
            if self.pending.remove(&frame_id).is_some() {
                self.stats.expired_frames = self.stats.expired_frames.saturating_add(1);
            }
        }
    }

    fn enforce_pending_limit(&mut self) {
        while self.pending.len() > self.config.max_pending_frames.max(1)
            || self
                .max_total_bytes
                .is_some_and(|limit| self.pending_bytes() > limit)
        {
            let Some(oldest_frame_id) = self
                .pending
                .iter()
                .min_by_key(|(_, pending)| pending.created_at)
                .map(|(frame_id, _)| *frame_id)
            else {
                break;
            };
            if self.pending.remove(&oldest_frame_id).is_some() {
                self.stats.evicted_frames = self.stats.evicted_frames.saturating_add(1);
            }
        }
    }

    fn pending_bytes(&self) -> usize {
        self.pending
            .values()
            .flat_map(|frame| frame.fragments.values())
            .fold(0_usize, |total, chunk| total.saturating_add(chunk.len()))
    }
}

#[derive(Debug, Error)]
pub enum QuinnTransportError {
    #[error("{0}")]
    Message(String),
}
