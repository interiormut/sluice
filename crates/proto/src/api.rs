//! Request and response bodies of the layer-1 endpoints.

use serde::{Deserialize, Serialize};

use crate::{Download, DownloadId};

/// `GET /api/v1/health`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Health {
    pub version: String,
    pub api: u32,
}

/// `POST /api/v1/downloads` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddDownloads {
    pub urls: Vec<String>,
}

/// `{ "downloads": [...] }`: the response of `GET` and `POST
/// /api/v1/downloads`, and the data of the `snapshot` event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Downloads {
    pub downloads: Vec<Download>,
}

/// `{ "id": ... }`: the data of the `remove` event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Removed {
    pub id: DownloadId,
}
