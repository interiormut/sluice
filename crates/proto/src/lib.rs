//! Types shared by every part of Sluice: `sluiced`, `sluicectl` and the
//! Tauri app. The wire format is the contract in `docs/api.md`; field names
//! and nullability here must match it exactly.
//!
//! Nullable contract fields are `Option<T>` *without* `skip_serializing_if`:
//! the contract says `null`, not "absent".

pub mod api;
pub mod app;
pub mod ctl;
pub mod download;
pub mod error;
pub mod event;
pub mod netns;
pub mod paths;
pub mod vpn;

pub use api::{AddDownloads, Downloads, Health, Removed};
pub use download::{Download, DownloadId, DownloadStatus, Host};
pub use error::{ApiError, ErrorBody, ErrorCode};
pub use event::Event;
pub use vpn::{Vpn, VpnState};

/// The layer-1 API version: the `v1` in `/api/v1` and the `api` field of
/// `GET /api/v1/health`. The app refuses to talk to a daemon whose `api`
/// differs.
pub const API_VERSION: u32 = 1;

/// Path prefix of every layer-1 endpoint.
pub const API_PREFIX: &str = "/api/v1";

/// Timestamps travel as ISO 8601 (RFC 3339) strings in UTC.
pub type Timestamp = chrono::DateTime<chrono::Utc>;
