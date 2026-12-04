//! Engine and API tests against a local HTTP server. Loopback is allowed
//! through `allow_ranges`, and the VPN state is set by hand.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use sluice_proto::{Download, DownloadStatus, ErrorCode, Event, Vpn, VpnState};
use tokio::sync::{Notify, broadcast, watch};

use crate::config::Config;
use crate::engine::Engine;
use crate::filter::Filter;
use crate::net::Net;

const SIZE: usize = 300_000;

fn body() -> Vec<u8> {
    (0..SIZE).map(|i| (i % 251) as u8).collect()
}

#[derive(Clone, Default)]
struct Srv {
    /// Requests to /flaky so far.
    flaky_hits: Arc<AtomicUsize>,
    ranges_seen: Arc<std::sync::Mutex<Vec<String>>>,
}

/// Serves `body()` with Range support and an ETag.
async fn file(State(s): State<Srv>, headers: HeaderMap) -> Response {
    let data = body();
    if let Some(r) = headers.get(header::RANGE).and_then(|v| v.to_str().ok()) {
        s.ranges_seen.lock().unwrap().push(r.to_owned());
        let start: usize = r.trim_start_matches("bytes=").trim_end_matches('-').parse().unwrap();
        if headers.get(header::IF_RANGE).and_then(|v| v.to_str().ok()) == Some("\"v1\"") {
            return Response::builder()
                .status(206)
                .header(header::CONTENT_RANGE, format!("bytes {start}-{}/{SIZE}", SIZE - 1))
                .header(header::ETAG, "\"v1\"")
                .header(header::ACCEPT_RANGES, "bytes")
                .body(Body::from(data[start..].to_vec()))
                .unwrap();
        }
    }
    Response::builder()
        .header(header::ETAG, "\"v1\"")
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_LENGTH, SIZE)
        .body(Body::from(data))
        .unwrap()
}

/// First request: sends a third of the file then drops the connection.
/// Later requests behave like `file`.
async fn flaky(State(s): State<Srv>, headers: HeaderMap) -> Response {
    if s.flaky_hits.fetch_add(1, Ordering::SeqCst) == 0 {
        let part = body()[..SIZE / 3].to_vec();
        // Pause before failing, so the headers and the first part are
        // flushed before the connection drops.
        let stream = futures_util::stream::once(async move { Ok::<_, std::io::Error>(axum::body::Bytes::from(part)) })
            .chain(futures_util::stream::once(async {
                tokio::time::sleep(Duration::from_millis(100)).await;
                Err(std::io::Error::other("connection dropped"))
            }));
        return Response::builder()
            .header(header::ETAG, "\"v1\"")
            .header(header::ACCEPT_RANGES, "bytes")
            .header(header::CONTENT_LENGTH, SIZE)
            .body(Body::from_stream(stream))
            .unwrap();
    }
    file(State(s), headers).await
}

/// Sends a little, then never finishes.
async fn hang() -> Response {
    let stream = futures_util::stream::once(async { Ok::<_, std::io::Error>(axum::body::Bytes::from_static(b"abc")) })
        .chain(futures_util::stream::pending());
    Response::builder().header(header::CONTENT_LENGTH, 1000).body(Body::from_stream(stream)).unwrap()
}

use futures_util::StreamExt as _;

async fn server() -> (SocketAddr, Srv) {
    let srv = Srv::default();
    let app = Router::new()
        .route("/files/data.bin", get(file))
        .route("/flaky.bin", get(flaky))
        .route("/hang", get(hang))
        .route("/named", get(|| async { ([(header::CONTENT_DISPOSITION, "attachment; filename=\"report.pdf\"")], "pdf") }))
        .route("/gone", get(|| async { StatusCode::NOT_FOUND }))
        .route("/busy", get(|| async { StatusCode::SERVICE_UNAVAILABLE }))
        .route("/to-private", get(|| async { (StatusCode::FOUND, [(header::LOCATION, "http://10.9.9.9/x")]).into_response() }))
        .with_state(srv.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (addr, srv)
}

struct Harness {
    engine: Arc<Engine>,
    events: broadcast::Sender<Event>,
    vpn: watch::Sender<Vpn>,
    dir: tempfile::TempDir,
    cfg: Arc<Config>,
    net: Arc<Net>,
}

fn vpn(state: VpnState) -> Vpn {
    Vpn { state, ..crate::vpn::initial() }
}

fn harness_in(dir: tempfile::TempDir, state: VpnState) -> Harness {
    let cfg = Arc::new(Config {
        download_dir: dir.path().to_owned(),
        concurrency: 2,
        allow_ranges: vec!["127.0.0.0/8".parse().unwrap()],
        ..Config::default()
    });
    let net = Arc::new(Net::new(Filter::new(cfg.allow_ranges.clone())));
    let (events, _) = broadcast::channel(4096);
    let (vpn_tx, vpn_rx) = watch::channel(vpn(state));
    let records = crate::store::load(&cfg.state_dir()).unwrap();
    let engine = Engine::new(cfg.clone(), net.clone(), records, events.clone(), vpn_rx, Arc::new(Notify::new()));
    tokio::spawn(engine.clone().run_scheduler());
    Harness { engine, events, vpn: vpn_tx, dir, cfg, net }
}

fn harness(state: VpnState) -> Harness {
    harness_in(tempfile::tempdir().unwrap(), state)
}

async fn wait_for(h: &Harness, id: &sluice_proto::DownloadId, pred: impl Fn(&Download) -> bool) -> Download {
    for _ in 0..500 {
        if let Some(d) = h.engine.list().into_iter().find(|d| &d.id == id)
            && pred(&d)
        {
            return d;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out; last: {:?}", h.engine.list().into_iter().find(|d| &d.id == id));
}

#[tokio::test]
async fn downloads_a_file() {
    let (addr, _) = server().await;
    let h = harness(VpnState::Up);
    let mut rx = h.events.subscribe();
    let d = h.engine.add(&[format!("http://{addr}/files/data.bin")]).unwrap().remove(0);
    assert_eq!(d.status, DownloadStatus::Queued);
    assert_eq!(d.resolved_url.as_deref(), Some(d.url.as_str()));
    let d = wait_for(&h, &d.id, |d| d.status == DownloadStatus::Done).await;
    assert_eq!(d.filename.as_deref(), Some("data.bin"));
    assert_eq!((d.bytes_received, d.bytes_total), (SIZE as u64, Some(SIZE as u64)));
    assert!(d.resumable);
    assert_eq!(std::fs::read(h.dir.path().join("data.bin")).unwrap(), body());
    assert!(!h.dir.path().join("data.bin.part").exists());
    // Events: upserts, ending in done.
    let mut last = None;
    while let Ok(Event::Upsert(u)) = rx.try_recv() {
        last = Some(u.status);
    }
    assert_eq!(last, Some(DownloadStatus::Done));

    // Same URL again gets a new name.
    let d2 = h.engine.add(&[format!("http://{addr}/files/data.bin")]).unwrap().remove(0);
    let d2 = wait_for(&h, &d2.id, |d| d.status == DownloadStatus::Done).await;
    assert_eq!(d2.filename.as_deref(), Some("data (1).bin"));
}

#[tokio::test]
async fn resumes_after_a_dropped_connection() {
    let (addr, srv) = server().await;
    let h = harness(VpnState::Up);
    let d = h.engine.add(&[format!("http://{addr}/flaky.bin")]).unwrap().remove(0);
    let w = wait_for(&h, &d.id, |d| d.status == DownloadStatus::Waiting).await;
    assert!(w.error.is_some() && w.next_retry_at.is_some());
    assert_eq!(w.bytes_received, (SIZE / 3) as u64);
    // Retry now instead of waiting for the backoff.
    h.engine.retry(&d.id).unwrap();
    let d = wait_for(&h, &d.id, |d| d.status == DownloadStatus::Done).await;
    assert_eq!(d.bytes_received, SIZE as u64);
    assert_eq!(std::fs::read(h.dir.path().join("flaky.bin")).unwrap(), body());
    assert_eq!(*srv.ranges_seen.lock().unwrap(), vec![format!("bytes={}-", SIZE / 3)]);
}

#[tokio::test]
async fn names_from_content_disposition() {
    let (addr, _) = server().await;
    let h = harness(VpnState::Up);
    let d = h.engine.add(&[format!("http://{addr}/named")]).unwrap().remove(0);
    let d = wait_for(&h, &d.id, |d| d.status == DownloadStatus::Done).await;
    assert_eq!(d.filename.as_deref(), Some("report.pdf"));
}

#[tokio::test]
async fn http_errors() {
    let (addr, _) = server().await;
    let h = harness(VpnState::Up);
    let ds = h.engine.add(&[format!("http://{addr}/gone"), format!("http://{addr}/busy"), format!("http://{addr}/to-private")]).unwrap();
    let gone = wait_for(&h, &ds[0].id, |d| d.status == DownloadStatus::Failed).await;
    assert_eq!(gone.error.as_deref(), Some("HTTP 404 Not Found"));
    let busy = wait_for(&h, &ds[1].id, |d| d.status == DownloadStatus::Waiting).await;
    assert!(busy.error.unwrap().contains("503"));
    let private = wait_for(&h, &ds[2].id, |d| d.status == DownloadStatus::Failed).await;
    assert!(private.error.unwrap().contains("blocked target"), "redirect to a private address must fail");
    // Retry rules.
    assert_eq!(h.engine.retry(&ds[0].id).unwrap().status, DownloadStatus::Queued);
}

#[tokio::test]
async fn cancel_and_remove() {
    let (addr, _) = server().await;
    let h = harness(VpnState::Up);
    let d = h.engine.add(&[format!("http://{addr}/hang")]).unwrap().remove(0);
    let running = wait_for(&h, &d.id, |d| d.bytes_received == 3).await;
    let part = h.dir.path().join(format!("{}.part", running.filename.unwrap()));
    assert!(part.exists());
    let c = h.engine.cancel(&d.id).unwrap();
    assert_eq!((c.status, c.bytes_received), (DownloadStatus::Canceled, 0));
    assert!(!part.exists());
    assert_eq!(h.engine.cancel(&d.id).unwrap_err().code, ErrorCode::Conflict);
    h.engine.remove(&d.id).unwrap();
    assert!(h.engine.list().is_empty());
    assert_eq!(h.engine.remove(&d.id).unwrap_err().code, ErrorCode::NotFound);
}

#[tokio::test]
async fn submit_time_checks() {
    let h = harness(VpnState::Up);
    // Without the test's allow list, loopback is blocked.
    let strict = Engine::new(h.cfg.clone(), Arc::new(Net::new(Filter::default())), vec![], h.events.clone(), h.vpn.subscribe(), Arc::new(Notify::new()));
    let e = strict.add(&["https://example.com/a".into(), "http://127.0.0.1/x".into()]).unwrap_err();
    assert_eq!(e.code, ErrorCode::BlockedTarget);
    assert!(strict.list().is_empty(), "nothing is queued when one URL is refused");
    assert_eq!(strict.add(&["ftp://example.com/a".into()]).unwrap_err().code, ErrorCode::InvalidUrl);
    assert_eq!(strict.add(&["not a url".into()]).unwrap_err().code, ErrorCode::InvalidUrl);
    let ff = strict.add(&["https://fuckingfast.co/abc".into()]).unwrap().remove(0);
    assert_eq!((ff.host, ff.resolved_url), (sluice_proto::Host::Fuckingfast, None));
    let _ = &h.net;
}

#[tokio::test]
async fn holds_while_unconfigured_and_stops_when_unsafe() {
    let (addr, _) = server().await;
    let h = harness(VpnState::Unconfigured);
    let d = h.engine.add(&[format!("http://{addr}/hang")]).unwrap().remove(0);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(h.engine.list()[0].status, DownloadStatus::Queued);
    h.vpn.send(vpn(VpnState::Up)).unwrap();
    wait_for(&h, &d.id, |d| d.status == DownloadStatus::Downloading && d.bytes_received == 3).await;
    h.vpn.send(vpn(VpnState::Unsafe)).unwrap();
    let w = wait_for(&h, &d.id, |d| d.status == DownloadStatus::Waiting).await;
    assert!(w.error.unwrap().contains("self-check"));
    h.vpn.send(vpn(VpnState::Up)).unwrap();
    wait_for(&h, &d.id, |d| d.status == DownloadStatus::Downloading).await;
}

#[tokio::test]
async fn survives_a_restart() {
    let (addr, srv) = server().await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_owned();
    let h = harness_in(dir, VpnState::Up);
    let d = h.engine.add(&[format!("http://{addr}/flaky.bin")]).unwrap().remove(0);
    wait_for(&h, &d.id, |d| d.status == DownloadStatus::Waiting).await;
    h.engine.save().await;
    let Harness { dir, .. } = h;

    // A new engine on the same folder picks the download up and resumes.
    let h2 = harness_in(dir, VpnState::Unconfigured);
    let again = h2.engine.list().remove(0);
    assert_eq!(again.id, d.id);
    assert_eq!(again.bytes_received, (SIZE / 3) as u64);
    h2.engine.retry(&d.id).unwrap();
    h2.vpn.send(vpn(VpnState::Up)).unwrap();
    wait_for(&h2, &d.id, |d| d.status == DownloadStatus::Done).await;
    assert_eq!(std::fs::read(path.join("flaky.bin")).unwrap(), body());
    assert_eq!(srv.ranges_seen.lock().unwrap().len(), 1);
}

mod api {
    use super::*;
    use crate::api::{AppState, router, with_token};
    use axum::http::Request;
    use tower::ServiceExt as _;

    fn app(h: &Harness) -> Router {
        router(AppState { engine: h.engine.clone(), vpn: h.vpn.subscribe() })
    }

    async fn call(app: Router, req: Request<Body>) -> (StatusCode, serde_json::Value) {
        let resp = app.oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null))
    }

    #[tokio::test]
    async fn endpoints() {
        let h = harness(VpnState::Unconfigured);
        let (s, v) = call(app(&h), Request::get("/api/v1/health").body(Body::empty()).unwrap()).await;
        assert_eq!((s, v["api"].as_u64()), (StatusCode::OK, Some(1)));

        let add = |body: &str| {
            Request::post("/api/v1/downloads").header("content-type", "application/json").body(Body::from(body.to_owned())).unwrap()
        };
        let (s, v) = call(app(&h), add(r#"{"urls":["https://example.com/a.zip"]}"#)).await;
        assert_eq!(s, StatusCode::CREATED);
        let id = v["downloads"][0]["id"].as_str().unwrap().to_owned();
        assert_eq!(v["downloads"][0]["status"], "queued");
        assert!(v["downloads"][0]["filename"].is_null());

        let (s, v) = call(app(&h), add(r#"{"urls":["http://192.168.1.1/"]}"#)).await;
        assert_eq!((s, v["error"]["code"].as_str()), (StatusCode::BAD_REQUEST, Some("blocked_target")));
        assert!(v["error"]["details"].is_object());
        let (s, v) = call(app(&h), add("nonsense")).await;
        assert_eq!((s, v["error"]["code"].as_str()), (StatusCode::BAD_REQUEST, Some("invalid_url")));

        let (s, v) = call(app(&h), Request::get("/api/v1/downloads").body(Body::empty()).unwrap()).await;
        assert_eq!((s, v["downloads"].as_array().unwrap().len()), (StatusCode::OK, 1));
        let (s, _) = call(app(&h), Request::post(format!("/api/v1/downloads/{id}/retry")).body(Body::empty()).unwrap()).await;
        assert_eq!(s, StatusCode::CONFLICT);
        let (s, v) = call(app(&h), Request::post(format!("/api/v1/downloads/{id}/cancel")).body(Body::empty()).unwrap()).await;
        assert_eq!((s, v["status"].as_str()), (StatusCode::OK, Some("canceled")));
        let (s, _) = call(app(&h), Request::delete(format!("/api/v1/downloads/{id}")).body(Body::empty()).unwrap()).await;
        assert_eq!(s, StatusCode::NO_CONTENT);
        let (s, v) = call(app(&h), Request::delete(format!("/api/v1/downloads/{id}")).body(Body::empty()).unwrap()).await;
        assert_eq!((s, v["error"]["code"].as_str()), (StatusCode::NOT_FOUND, Some("not_found")));
        let (s, v) = call(app(&h), Request::get("/api/v1/nope").body(Body::empty()).unwrap()).await;
        assert_eq!((s, v["error"]["code"].as_str()), (StatusCode::NOT_FOUND, Some("not_found")));
        let (s, v) = call(app(&h), Request::get("/api/v1/vpn").body(Body::empty()).unwrap()).await;
        assert_eq!((s, v["state"].as_str()), (StatusCode::OK, Some("unconfigured")));
    }

    #[tokio::test]
    async fn token_required_on_tcp_router() {
        let h = harness(VpnState::Up);
        let tok = "t".repeat(32);
        let app = with_token(app(&h), tok.clone());
        let (s, v) = call(app.clone(), Request::get("/api/v1/health").body(Body::empty()).unwrap()).await;
        assert_eq!((s, v["error"]["code"].as_str()), (StatusCode::UNAUTHORIZED, Some("unauthorized")));
        let (s, _) = call(app.clone(), Request::get("/api/v1/health").header("authorization", "Bearer wrong").body(Body::empty()).unwrap()).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        let (s, _) = call(app, Request::get("/api/v1/health").header("authorization", format!("Bearer {tok}")).body(Body::empty()).unwrap()).await;
        assert_eq!(s, StatusCode::OK);
    }

    #[tokio::test]
    async fn sse_starts_with_snapshot_and_vpn() {
        let h = harness(VpnState::Unconfigured);
        h.engine.add(&["https://example.com/a".into()]).unwrap();
        let resp = app(&h).oneshot(Request::get("/api/v1/events").body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(resp.headers()["content-type"], "text/event-stream");
        let mut body = resp.into_body().into_data_stream();
        let mut text = String::new();
        while !(text.contains("event: snapshot") && text.contains("event: vpn")) {
            let chunk = tokio::time::timeout(Duration::from_secs(2), body.next()).await.unwrap().unwrap().unwrap();
            text.push_str(&String::from_utf8_lossy(&chunk));
        }
        let snap = text.find("event: snapshot").unwrap();
        assert!(snap < text.find("event: vpn").unwrap(), "{text}");
        assert!(text.contains("id: 1") && text.contains("\"downloads\":[{"));
        // A change arrives as an upsert.
        h.engine.add(&["https://example.com/b".into()]).unwrap();
        let chunk = tokio::time::timeout(Duration::from_secs(2), body.next()).await.unwrap().unwrap().unwrap();
        assert!(String::from_utf8_lossy(&chunk).contains("event: upsert"));
    }
}
