//! The namespace status file, `/run/sluice-netns/status.json`.
//!
//! **Not part of the contract**: it's internal between `sluicectl netns`
//! (writer, as root) and `sluiced` (reader, via the `sluice` group), which
//! always ship together.

use std::net::IpAddr;

use serde::{Deserialize, Serialize};

use crate::Timestamp;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetnsStatus {
    /// When `sluicectl netns` last wrote the file. A file older than
    /// [`STALE_AFTER_SECS`] means the namespace service has stopped updating
    /// it, and its contents should be treated as unknown.
    pub written_at: Timestamp,
    /// Whether `/etc/sluice/wg.conf` exists and `wg0` was set up from it.
    pub configured: bool,
    /// `Endpoint` of the peer, e.g. `"1.2.3.4:51820"`.
    pub server: Option<String>,
    pub last_handshake_at: Option<Timestamp>,
    /// The in-tunnel DNS servers from the config's `DNS` line. The daemon
    /// can't read `/etc/sluice` (root, `0700`), so it gets them here. Empty
    /// when unconfigured.
    pub dns: Vec<IpAddr>,
}

/// How often `sluicectl netns` rewrites the file.
pub const WRITE_INTERVAL_SECS: u64 = 10;

/// Older than this, the file is stale.
pub const STALE_AFTER_SECS: i64 = 30;
