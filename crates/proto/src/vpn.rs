//! The `Vpn` object of layer 1.

use serde::{Deserialize, Serialize};

use crate::Timestamp;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VpnState {
    /// No WireGuard config set; the namespace has only `lo`.
    Unconfigured,
    /// Self-check passes and the last handshake is recent.
    Up,
    /// Self-check passes but there's no recent handshake.
    Down,
    /// The self-check failed; see `Vpn::problems`.
    Unsafe,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Vpn {
    pub state: VpnState,
    /// `Endpoint` from the config, e.g. `"1.2.3.4:51820"`.
    pub server: Option<String>,
    pub last_handshake_at: Option<Timestamp>,
    /// Last IP seen by the exit-IP check.
    pub exit_ip: Option<String>,
    pub exit_ip_checked_at: Option<Timestamp>,
    /// Why the self-check failed; empty when it passes.
    pub problems: Vec<String>,
}

/// A handshake older than this means the tunnel is `down`.
pub const HANDSHAKE_FRESH_SECS: i64 = 180;
