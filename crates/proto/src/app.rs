//! Layer 2: the types the Tauri core exchanges with the React UI. The daemon
//! never uses these.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::{ApiError, ErrorCode, paths};

/// How the app reaches the daemon.
///
/// `token` is skipped when `None`: `connection_get` returns a TCP connection
/// without its token, which lives in the OS keyring.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Connection {
    Unix {
        path: String,
    },
    Tcp {
        host: String,
        port: u16,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token: Option<String>,
    },
}

impl Default for Connection {
    fn default() -> Self {
        Self::Unix { path: paths::DEFAULT_SOCKET.to_owned() }
    }
}

impl Connection {
    /// The same connection with the token removed, for `connection_get`.
    pub fn without_token(&self) -> Self {
        match self {
            Self::Tcp { host, port, .. } => {
                Self::Tcp { host: host.clone(), port: *port, token: None }
            }
            unix => unix.clone(),
        }
    }
}

// Hand-written so the token never ends up in a log.
impl fmt::Debug for Connection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unix { path } => f.debug_struct("Unix").field("path", path).finish(),
            Self::Tcp { host, port, token } => f
                .debug_struct("Tcp")
                .field("host", host)
                .field("port", port)
                .field("token", &token.as_ref().map(|_| "<redacted>"))
                .finish(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "lowercase", rename_all_fields = "camelCase")]
pub enum ConnectionState {
    Disconnected,
    Connecting,
    Connected { daemon_version: String },
    Error { message: String },
}

/// Codes a layer-2 command can reject with: the daemon's own, plus the
/// app-side ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandErrorCode {
    InvalidUrl,
    BlockedTarget,
    NotFound,
    Conflict,
    Unauthorized,
    Internal,
    /// The daemon can't be reached.
    DaemonUnreachable,
    /// The pkexec password prompt was dismissed.
    AuthCanceled,
    /// `sluicectl set-config` rejected the file; the message lists why.
    InvalidConfig,
}

impl From<ErrorCode> for CommandErrorCode {
    fn from(code: ErrorCode) -> Self {
        match code {
            ErrorCode::InvalidUrl => Self::InvalidUrl,
            ErrorCode::BlockedTarget => Self::BlockedTarget,
            ErrorCode::NotFound => Self::NotFound,
            ErrorCode::Conflict => Self::Conflict,
            ErrorCode::Unauthorized => Self::Unauthorized,
            ErrorCode::Internal => Self::Internal,
        }
    }
}

/// What a failed command rejects with: `{ code, message }`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandError {
    pub code: CommandErrorCode,
    pub message: String,
}

impl CommandError {
    pub fn new(code: CommandErrorCode, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }
}

impl From<ApiError> for CommandError {
    fn from(e: ApiError) -> Self {
        Self { code: e.code.into(), message: e.message }
    }
}

impl fmt::Display for CommandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}: {}", self.code, self.message)
    }
}

impl std::error::Error for CommandError {}

/// Event names the Tauri core emits to the webview.
pub mod events {
    /// `ConnectionState`
    pub const CONNECTION_STATE: &str = "connection://state";
    /// `Download[]` (unwrapped, unlike layer 1's `{ downloads }`)
    pub const DOWNLOADS_SNAPSHOT: &str = "downloads://snapshot";
    /// `Download`
    pub const DOWNLOADS_UPSERT: &str = "downloads://upsert";
    /// `{ id }`
    pub const DOWNLOADS_REMOVE: &str = "downloads://remove";
    /// `Vpn`
    pub const VPN_STATUS: &str = "vpn://status";
}
