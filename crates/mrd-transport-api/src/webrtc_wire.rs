use std::fmt;
use thiserror::Error;
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

const RESTART_ROUTE_TOKEN_BYTES: usize = 32;

pub const DEFAULT_MAX_H264_ACCESS_UNIT_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum TransportError {
    #[error("{0}")]
    Message(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum H264Profile {
    Baseline,
    High,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CandidateKind {
    Unknown,
    Host,
    ServerReflexive,
    PeerReflexive,
    Relay,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SelectedCandidatePairStats {
    pub local_candidate_id: String,
    pub remote_candidate_id: String,
    pub local_candidate_kind: CandidateKind,
    pub remote_candidate_kind: CandidateKind,
    pub nominated: bool,
    pub packets_sent: u32,
    pub packets_received: u32,
    pub bytes_sent: u64,
    pub bytes_received: u64,
    pub current_round_trip_time: f64,
}

pub const CTRL_REL_LABEL: &str = "ctrl_rel";
pub const CTRL_RT_LABEL: &str = "ctrl_rt";
pub const BULK_LABEL: &str = "bulk";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlLane {
    Reliable,
    Realtime,
    Bulk,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlChannelInfo {
    pub label: String,
    pub ordered: bool,
    pub max_retransmits: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlChannels {
    pub reliable: ControlChannelInfo,
    pub realtime: ControlChannelInfo,
    pub bulk: ControlChannelInfo,
}

#[derive(Clone, PartialEq, Eq, Hash, Zeroize, ZeroizeOnDrop)]
pub struct RestartRouteToken([u8; RESTART_ROUTE_TOKEN_BYTES]);

impl RestartRouteToken {
    pub fn as_bytes(&self) -> &[u8; RESTART_ROUTE_TOKEN_BYTES] {
        &self.0
    }

    pub fn generate() -> Result<Self, TransportError> {
        let mut bytes = Zeroizing::new([0_u8; RESTART_ROUTE_TOKEN_BYTES]);
        getrandom::fill(&mut *bytes).map_err(|_| {
            TransportError::Message("secure restart route token generation failed".into())
        })?;
        Ok(Self(*bytes))
    }

    pub fn from_wire(value: &str) -> Result<Self, TransportError> {
        if value.len() != RESTART_ROUTE_TOKEN_BYTES * 2 || !value.is_ascii() {
            return Err(TransportError::Message(
                "invalid restart route token encoding".into(),
            ));
        }
        let mut bytes = Zeroizing::new([0_u8; RESTART_ROUTE_TOKEN_BYTES]);
        for (index, pair) in value.as_bytes().as_chunks::<2>().0.iter().enumerate() {
            let high = decode_hex(pair[0]).ok_or_else(invalid_route_token)?;
            let low = decode_hex(pair[1]).ok_or_else(invalid_route_token)?;
            bytes[index] = (high << 4) | low;
        }
        Ok(Self(*bytes))
    }

    pub fn to_wire(&self) -> Zeroizing<String> {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut output = Zeroizing::new(String::with_capacity(RESTART_ROUTE_TOKEN_BYTES * 2));
        for byte in self.0 {
            output.push(char::from(HEX[usize::from(byte >> 4)]));
            output.push(char::from(HEX[usize::from(byte & 0x0f)]));
        }
        output
    }
}

impl fmt::Debug for RestartRouteToken {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("RestartRouteToken([REDACTED])")
    }
}

impl fmt::Display for RestartRouteToken {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("[REDACTED]")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionDescriptionType {
    Offer,
    Answer,
}

#[derive(Clone, PartialEq, Eq, Zeroize, ZeroizeOnDrop)]
pub struct SessionDescription {
    #[zeroize(skip)]
    pub kind: SessionDescriptionType,
    pub sdp: String,
    /// Authenticated signaling generation. Initial negotiation is generation zero.
    #[zeroize(skip)]
    pub generation: u64,
    pub restart_route_token: Option<RestartRouteToken>,
}

impl SessionDescription {
    pub fn from_wire(
        kind: SessionDescriptionType,
        sdp: String,
        generation: u64,
        restart_route_token: Option<&str>,
    ) -> Result<Self, TransportError> {
        let restart_route_token = parse_wire_route(generation, restart_route_token)?;
        Ok(Self {
            kind,
            sdp,
            generation,
            restart_route_token,
        })
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn restart_route_token(&self) -> Option<&RestartRouteToken> {
        self.restart_route_token.as_ref()
    }

    pub fn initial(kind: SessionDescriptionType, sdp: String) -> Self {
        Self {
            kind,
            sdp,
            generation: 0,
            restart_route_token: None,
        }
    }

    pub fn bind_restart(&mut self, generation: u64, token: RestartRouteToken) {
        self.generation = generation;
        self.restart_route_token = Some(token);
    }

    pub fn clear_restart_binding(&mut self) {
        self.generation = 0;
        self.restart_route_token = None;
    }
}

impl fmt::Debug for SessionDescription {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SessionDescription")
            .field("kind", &self.kind)
            .field("sdp", &"[REDACTED]")
            .field("generation", &self.generation)
            .field(
                "restart_route_token",
                &self.restart_route_token.as_ref().map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq, Zeroize, ZeroizeOnDrop)]
pub struct IceCandidate {
    pub candidate: String,
    pub sdp_mid: Option<String>,
    #[zeroize(skip)]
    pub sdp_mline_index: Option<u16>,
    pub username_fragment: Option<String>,
    /// Authenticated signaling generation. Initial negotiation is generation zero.
    #[zeroize(skip)]
    pub generation: u64,
    pub restart_route_token: Option<RestartRouteToken>,
}

impl IceCandidate {
    pub fn initial(
        candidate: String,
        sdp_mid: Option<String>,
        sdp_mline_index: Option<u16>,
        username_fragment: Option<String>,
    ) -> Self {
        Self {
            candidate,
            sdp_mid,
            sdp_mline_index,
            username_fragment,
            generation: 0,
            restart_route_token: None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn from_wire(
        candidate: String,
        sdp_mid: Option<String>,
        sdp_mline_index: Option<u16>,
        username_fragment: Option<String>,
        generation: u64,
        restart_route_token: Option<&str>,
    ) -> Result<Self, TransportError> {
        let restart_route_token = parse_wire_route(generation, restart_route_token)?;
        Ok(Self {
            candidate,
            sdp_mid,
            sdp_mline_index,
            username_fragment,
            generation,
            restart_route_token,
        })
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn restart_route_token(&self) -> Option<&RestartRouteToken> {
        self.restart_route_token.as_ref()
    }

    pub fn bind_restart(&mut self, generation: u64, token: RestartRouteToken) {
        self.generation = generation;
        self.restart_route_token = Some(token);
    }

    pub fn clear_restart_binding(&mut self) {
        self.generation = 0;
        self.restart_route_token = None;
    }
}

impl fmt::Debug for IceCandidate {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("IceCandidate")
            .field("candidate", &"[REDACTED]")
            .field("sdp_mid", &self.sdp_mid)
            .field("sdp_mline_index", &self.sdp_mline_index)
            .field("username_fragment", &"[REDACTED]")
            .field("generation", &self.generation)
            .field(
                "restart_route_token",
                &self.restart_route_token.as_ref().map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

#[derive(Debug, Clone)]
pub struct RestartRouteEvidence {
    pub generation: u64,
    pub route_id: u64,
    pub selected_pair: SelectedCandidatePairStats,
    pub control_round_trip: bool,
    pub media_round_trip: bool,
}

impl RestartRouteEvidence {
    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn selected_pair(&self) -> &SelectedCandidatePairStats {
        &self.selected_pair
    }

    pub fn control_round_trip(&self) -> bool {
        self.control_round_trip
    }

    pub fn media_round_trip(&self) -> bool {
        self.media_round_trip
    }
}

fn decode_hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

fn invalid_route_token() -> TransportError {
    TransportError::Message("invalid restart route token encoding".into())
}

fn parse_wire_route(
    generation: u64,
    token: Option<&str>,
) -> Result<Option<RestartRouteToken>, TransportError> {
    match (generation, token) {
        (0, None) => Ok(None),
        (0, Some(_)) => Err(TransportError::Message(
            "initial signaling must not carry a restart route token".into(),
        )),
        (_, Some(token)) => RestartRouteToken::from_wire(token).map(Some),
        (_, None) => Err(TransportError::Message(
            "restart signaling requires an opaque route token".into(),
        )),
    }
}
