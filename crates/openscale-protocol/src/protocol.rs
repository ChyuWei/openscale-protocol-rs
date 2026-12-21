use crate::{Measurement, UserProfile, Uuid};
use std::collections::BTreeMap;

/// Construct one context per (model, physical device, user).
#[derive(Default, Clone)]
pub struct SessionContext {
    pub user: UserProfile,
    /// S3 needs 12 bytes of host entropy only if no valid ID24 is stored.
    pub random_bytes: Vec<u8>,
    pub persisted_state: BTreeMap<String, String>,
}

impl std::fmt::Debug for SessionContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionContext")
            .field("persisted_entries", &self.persisted_state.len())
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TimerId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum OperationError {
    NotConnected,
    Timeout,
    NotFound,
    PermissionDenied,
    Unsupported,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ProtocolError {
    MissingProfileField(&'static str),
    InvalidProfileField(&'static str),
    InsufficientEntropy,
    HandshakeFailed,
    HandshakeTimeout,
    OperationFailed(OperationError),
    UnsupportedModel,
}
impl std::fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for ProtocolError {}

#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ProtocolInput {
    Connected {
        now_unix_secs: u64,
    },
    Notification {
        service: Uuid,
        characteristic: Uuid,
        data: Vec<u8>,
    },
    ReadResponse {
        service: Uuid,
        characteristic: Uuid,
        data: Vec<u8>,
    },
    /// A required Subscribe, Write or Read failed. Abort the remaining batch.
    OperationFailed(OperationError),
    TimerFired(TimerId),
    Disconnected,
}

#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum ProtocolAction {
    Subscribe {
        service: Uuid,
        characteristic: Uuid,
    },
    Write {
        service: Uuid,
        characteristic: Uuid,
        data: Vec<u8>,
        with_response: bool,
    },
    Read {
        service: Uuid,
        characteristic: Uuid,
    },
    SetTimer {
        id: TimerId,
        delay_ms: u64,
    },
    CancelTimer(TimerId),
    Disconnect,
    EmitLiveWeight {
        weight_kg: f32,
    },
    EmitBattery {
        percent: u8,
    },
    EmitDeviceTime {
        unix_secs: u64,
    },
    /// Device-reported text fields in wire order. May include identifiers.
    EmitDeviceInfo {
        fields: Vec<String>,
    },
    /// Previously stored sample, never a newly completed weighing.
    EmitCachedMeasurement(Measurement),
    EmitMeasurement(Measurement),
    /// Best-effort cache update. Hosts without storage may skip it. On failure,
    /// continue the batch without sending OperationFailed to the session.
    PersistState {
        key: String,
        value: String,
    },
    Fail(ProtocolError),
}

/// A single connection. Disconnected is the final input and may flush a result.
pub trait GattScaleSession {
    fn handle(&mut self, input: ProtocolInput) -> Vec<ProtocolAction>;
}
