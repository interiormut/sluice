//! Server-Sent Events on `GET /api/v1/events`.
//!
//! The SSE event name carries the kind and `data:` carries the JSON, so this
//! isn't a serde-tagged enum: use [`Event::name`], [`Event::data`] and
//! [`Event::parse`].

use std::fmt;

use crate::{Download, Downloads, Removed, Vpn};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// Right after connecting.
    Snapshot(Downloads),
    /// An entry is added or changes.
    Upsert(Download),
    /// An entry is deleted.
    Remove(Removed),
    /// Right after connecting, and whenever the VPN status changes.
    Vpn(Vpn),
}

impl Event {
    pub const SNAPSHOT: &str = "snapshot";
    pub const UPSERT: &str = "upsert";
    pub const REMOVE: &str = "remove";
    pub const VPN: &str = "vpn";

    /// The SSE `event:` field.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Snapshot(_) => Self::SNAPSHOT,
            Self::Upsert(_) => Self::UPSERT,
            Self::Remove(_) => Self::REMOVE,
            Self::Vpn(_) => Self::VPN,
        }
    }

    /// The SSE `data:` field: one line of JSON.
    pub fn data(&self) -> String {
        let result = match self {
            Self::Snapshot(d) => serde_json::to_string(d),
            Self::Upsert(d) => serde_json::to_string(d),
            Self::Remove(d) => serde_json::to_string(d),
            Self::Vpn(d) => serde_json::to_string(d),
        };
        // These types have string keys and no fallible Serialize impls.
        result.expect("event data always serializes")
    }

    /// Rebuilds an event from an SSE `event:` name and `data:` payload.
    pub fn parse(name: &str, data: &str) -> Result<Self, EventParseError> {
        let json = |e| EventParseError::Data(name.to_owned(), e);
        Ok(match name {
            Self::SNAPSHOT => Self::Snapshot(serde_json::from_str(data).map_err(json)?),
            Self::UPSERT => Self::Upsert(serde_json::from_str(data).map_err(json)?),
            Self::REMOVE => Self::Remove(serde_json::from_str(data).map_err(json)?),
            Self::VPN => Self::Vpn(serde_json::from_str(data).map_err(json)?),
            other => return Err(EventParseError::UnknownEvent(other.to_owned())),
        })
    }
}

#[derive(Debug)]
pub enum EventParseError {
    UnknownEvent(String),
    Data(String, serde_json::Error),
}

impl fmt::Display for EventParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownEvent(name) => write!(f, "unknown event {name:?}"),
            Self::Data(name, e) => write!(f, "bad data for event {name:?}: {e}"),
        }
    }
}

impl std::error::Error for EventParseError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::UnknownEvent(_) => None,
            Self::Data(_, e) => Some(e),
        }
    }
}
