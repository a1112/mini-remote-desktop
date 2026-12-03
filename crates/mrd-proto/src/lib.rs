use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct DeviceId(pub String);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct SessionId(pub String);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum BackendRole {
    Controller,
    Agent,
    Peer,
}

impl BackendRole {
    /// Authenticated full clients can act as either endpoint. Registration
    /// must still bind the exact declared role to its backend credential.
    pub fn has_capability(&self, required: BackendRole) -> bool {
        self == &required
            || (matches!(self, Self::Peer) && matches!(required, Self::Controller | Self::Agent))
    }
}

#[derive(Debug, Error)]
pub enum ProtoError {
    #[error("invalid identifier")]
    InvalidIdentifier,
}

#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum DecodePolicy {
    #[default]
    Auto,
    Software,
    D3d11va,
    Nvdec,
}

impl DecodePolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Software => "software",
            Self::D3d11va => "d3d11va",
            Self::Nvdec => "nvdec",
        }
    }
}
