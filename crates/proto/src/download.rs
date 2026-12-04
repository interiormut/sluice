//! The `Download` object of layer 1.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::Timestamp;

/// Daemon-assigned, opaque download id.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DownloadId(pub String);

impl fmt::Display for DownloadId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<String> for DownloadId {
    fn from(s: String) -> Self {
        Self(s)
    }
}

/// Which host handler owns a download.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Host {
    Direct,
    Fuckingfast,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DownloadStatus {
    Queued,
    Resolving,
    Downloading,
    Waiting,
    Done,
    Failed,
    Canceled,
}

impl DownloadStatus {
    /// `done`, `failed` or `canceled`: nothing more happens without a manual
    /// retry.
    pub fn is_finished(self) -> bool {
        matches!(self, Self::Done | Self::Failed | Self::Canceled)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Download {
    pub id: DownloadId,
    /// Exactly what the user pasted.
    pub url: String,
    pub host: Host,
    /// The file's real URL; equals `url` for `direct`.
    pub resolved_url: Option<String>,
    /// Sanitized; known after resolving or once headers arrive.
    pub filename: Option<String>,
    pub status: DownloadStatus,
    pub bytes_received: u64,
    /// `None` when the server sends no `Content-Length`.
    pub bytes_total: Option<u64>,
    /// The server accepts `Range` requests.
    pub resumable: bool,
    /// Last error, for people; set for `waiting` and `failed`.
    pub error: Option<String>,
    /// Set while `waiting`.
    pub next_retry_at: Option<Timestamp>,
    pub created_at: Timestamp,
}
