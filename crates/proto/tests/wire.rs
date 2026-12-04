//! Wire-format checks against `docs/api.md`. These compare against JSON
//! literals, not round-trips: a wrong field name or a missing `null` would
//! round-trip fine.

use chrono::{TimeZone, Utc};
use serde_json::{Value, json};
use sluice_proto::app::{CommandError, CommandErrorCode, Connection, ConnectionState};
use sluice_proto::netns::NetnsStatus;
use sluice_proto::*;

fn ts() -> Timestamp {
    Utc.with_ymd_and_hms(2026, 12, 5, 1, 2, 3).unwrap()
}

fn fresh_download() -> Download {
    Download {
        id: DownloadId("d1".into()),
        url: "https://fuckingfast.co/abc".into(),
        host: Host::Fuckingfast,
        resolved_url: None,
        filename: None,
        status: DownloadStatus::Queued,
        bytes_received: 0,
        bytes_total: None,
        resumable: false,
        error: None,
        next_retry_at: None,
        created_at: ts(),
    }
}

fn to(v: &impl serde::Serialize) -> Value {
    serde_json::to_value(v).unwrap()
}

#[test]
fn download_nullable_fields_are_null_not_absent() {
    assert_eq!(
        to(&fresh_download()),
        json!({
            "id": "d1",
            "url": "https://fuckingfast.co/abc",
            "host": "fuckingfast",
            "resolvedUrl": null,
            "filename": null,
            "status": "queued",
            "bytesReceived": 0,
            "bytesTotal": null,
            "resumable": false,
            "error": null,
            "nextRetryAt": null,
            "createdAt": "2026-12-05T01:02:03Z"
        })
    );
}

#[test]
fn download_filled_in() {
    let d = Download {
        host: Host::Direct,
        resolved_url: Some("https://e.com/a.zip".into()),
        filename: Some("a.zip".into()),
        status: DownloadStatus::Waiting,
        bytes_received: 10,
        bytes_total: Some(100),
        resumable: true,
        error: Some("timed out".into()),
        next_retry_at: Some(ts()),
        ..fresh_download()
    };
    let v = to(&d);
    assert_eq!(v["host"], "direct");
    assert_eq!(v["status"], "waiting");
    assert_eq!(v["bytesTotal"], 100);
    assert_eq!(v["nextRetryAt"], "2026-12-05T01:02:03Z");
    assert_eq!(serde_json::from_value::<Download>(v).unwrap(), d);
}

#[test]
fn statuses() {
    let all = [
        (DownloadStatus::Queued, "queued"),
        (DownloadStatus::Resolving, "resolving"),
        (DownloadStatus::Downloading, "downloading"),
        (DownloadStatus::Waiting, "waiting"),
        (DownloadStatus::Done, "done"),
        (DownloadStatus::Failed, "failed"),
        (DownloadStatus::Canceled, "canceled"),
    ];
    for (s, name) in all {
        assert_eq!(to(&s), json!(name));
    }
}

#[test]
fn vpn() {
    let v = Vpn {
        state: VpnState::Unconfigured,
        server: None,
        last_handshake_at: None,
        exit_ip: None,
        exit_ip_checked_at: None,
        problems: vec![],
    };
    assert_eq!(
        to(&v),
        json!({
            "state": "unconfigured",
            "server": null,
            "lastHandshakeAt": null,
            "exitIp": null,
            "exitIpCheckedAt": null,
            "problems": []
        })
    );
    for (s, name) in [
        (VpnState::Up, "up"),
        (VpnState::Down, "down"),
        (VpnState::Unsafe, "unsafe"),
    ] {
        assert_eq!(to(&s), json!(name));
    }
}

#[test]
fn error_body_has_empty_details_object() {
    let body = ErrorBody::from(ApiError::new(ErrorCode::InvalidUrl, "not http"));
    assert_eq!(
        to(&body),
        json!({ "error": { "code": "invalid_url", "message": "not http", "details": {} } })
    );
    // A daemon that omits details still parses.
    let parsed: ErrorBody =
        serde_json::from_value(json!({ "error": { "code": "conflict", "message": "m" } }))
            .unwrap();
    assert!(parsed.error.details.is_empty());
}

#[test]
fn error_code_names_match_as_str() {
    use ErrorCode::*;
    for c in [InvalidUrl, BlockedTarget, NotFound, Conflict, Unauthorized, Internal] {
        assert_eq!(to(&c), json!(c.as_str()));
    }
}

#[test]
fn health_and_requests() {
    let h = Health { version: "0.1.0".into(), api: API_VERSION };
    assert_eq!(to(&h), json!({ "version": "0.1.0", "api": 1 }));
    let add = AddDownloads { urls: vec!["https://example.com/a.zip".into()] };
    assert_eq!(to(&add), json!({ "urls": ["https://example.com/a.zip"] }));
}

#[test]
fn events() {
    let e = Event::Remove(Removed { id: DownloadId("d1".into()) });
    assert_eq!(e.name(), "remove");
    assert_eq!(e.data(), r#"{"id":"d1"}"#);
    assert_eq!(Event::parse(e.name(), &e.data()).unwrap(), e);

    let snap = Event::Snapshot(Downloads { downloads: vec![fresh_download()] });
    assert_eq!(snap.name(), "snapshot");
    let data: Value = serde_json::from_str(&snap.data()).unwrap();
    assert_eq!(data["downloads"][0]["id"], "d1");
    assert_eq!(Event::parse("snapshot", &snap.data()).unwrap(), snap);

    assert!(Event::parse("bogus", "{}").is_err());
    assert!(Event::parse("upsert", "{}").is_err());
}

#[test]
fn connection() {
    assert_eq!(
        to(&Connection::default()),
        json!({ "kind": "unix", "path": "/run/sluiced/sluiced.sock" })
    );
    let tcp = Connection::Tcp { host: "127.0.0.1".into(), port: 7878, token: Some("s3cret".into()) };
    assert_eq!(
        to(&tcp),
        json!({ "kind": "tcp", "host": "127.0.0.1", "port": 7878, "token": "s3cret" })
    );
    assert_eq!(
        to(&tcp.without_token()),
        json!({ "kind": "tcp", "host": "127.0.0.1", "port": 7878 })
    );
    assert!(!format!("{tcp:?}").contains("s3cret"));
}

#[test]
fn connection_state() {
    assert_eq!(to(&ConnectionState::Disconnected), json!({ "state": "disconnected" }));
    assert_eq!(to(&ConnectionState::Connecting), json!({ "state": "connecting" }));
    assert_eq!(
        to(&ConnectionState::Connected { daemon_version: "0.1.0".into() }),
        json!({ "state": "connected", "daemonVersion": "0.1.0" })
    );
    assert_eq!(
        to(&ConnectionState::Error { message: "no socket".into() }),
        json!({ "state": "error", "message": "no socket" })
    );
}

#[test]
fn command_errors() {
    let e = CommandError::new(CommandErrorCode::DaemonUnreachable, "m");
    assert_eq!(to(&e), json!({ "code": "daemon_unreachable", "message": "m" }));
    let from_api: CommandError = ApiError::new(ErrorCode::NotFound, "gone").into();
    assert_eq!(to(&from_api), json!({ "code": "not_found", "message": "gone" }));
    assert_eq!(to(&CommandErrorCode::AuthCanceled), json!("auth_canceled"));
    assert_eq!(to(&CommandErrorCode::InvalidConfig), json!("invalid_config"));
}

#[test]
fn netns_status() {
    let s = NetnsStatus {
        written_at: ts(),
        configured: true,
        server: Some("1.2.3.4:51820".into()),
        last_handshake_at: None,
        dns: vec!["10.2.0.1".parse().unwrap()],
    };
    assert_eq!(
        to(&s),
        json!({
            "writtenAt": "2026-12-05T01:02:03Z",
            "configured": true,
            "server": "1.2.3.4:51820",
            "lastHandshakeAt": null,
            "dns": ["10.2.0.1"]
        })
    );
}
