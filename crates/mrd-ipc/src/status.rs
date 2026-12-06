//! Read operations shared by native IPC and the loopback status API.

use crate::{IpcRequest, SessionInfo};
use mrd_proto::SessionId;
use serde::{Deserialize, Serialize};

/// Version of the independently consumable status contract.
pub const STATUS_API_VERSION: u16 = 1;

/// Status operations allowed for a local read credential.
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatusReadV1 {
    /// Service liveness and health.
    Service,
    /// The service-owned local capability snapshot.
    Capabilities,
    /// The service-owned LAN and WAN session list.
    Sessions,
}

impl StatusReadV1 {
    /// Preserve the existing native IPC wire and service dispatch.
    pub fn ipc_request(self) -> IpcRequest {
        match self {
            Self::Service => IpcRequest::ServiceHealth,
            Self::Capabilities => IpcRequest::CapabilitySnapshot,
            Self::Sessions => IpcRequest::ListSessions,
        }
    }
}

/// Successful response from one of the status v1 reads.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct StatusResponseV1<T> {
    /// Version of the outer response. Capabilities also have their own schema version.
    pub api_version: u16,
    /// Data returned by the selected read.
    pub data: T,
}

impl<T> StatusResponseV1<T> {
    /// Wrap data for an HTTP status v1 response.
    pub fn new(data: T) -> Self {
        Self {
            api_version: STATUS_API_VERSION,
            data,
        }
    }
}

/// A session summary safe to return to a local status reader.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionStatusV1 {
    /// Opaque session identifier from the owning service.
    pub session_id: SessionId,
    /// Local role, such as controller or agent.
    pub role: String,
    /// Current service-owned lifecycle state.
    pub state: String,
    /// Transport implementation, independent of the selected route.
    pub transport_kind: String,
    /// Whether the media sender is active.
    pub sender_active: bool,
    /// Whether the media receiver is active.
    pub receiver_active: bool,
}

impl From<SessionInfo> for SessionStatusV1 {
    fn from(session: SessionInfo) -> Self {
        Self {
            session_id: session.session_id,
            role: session.role,
            state: session.state,
            transport_kind: session.transport_kind,
            sender_active: session.sender_active,
            receiver_active: session.receiver_active,
        }
    }
}
