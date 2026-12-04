//! The daemon client (layer 1), over the Unix socket or TCP. No Tauri types
//! here, so it can be tested on its own.

use std::time::Duration;

use futures_util::StreamExt as _;
use sluice_proto::app::{CommandError, CommandErrorCode, Connection};
use sluice_proto::{AddDownloads, Download, DownloadId, Downloads, ErrorBody, Event, Health, Vpn};

use crate::sse::SseParser;

const CALL_TIMEOUT: Duration = Duration::from_secs(30);
/// The daemon sends a keep-alive comment every 15 s.
const SSE_READ_TIMEOUT: Duration = Duration::from_secs(45);

#[derive(Clone)]
pub struct DaemonClient {
    calls: reqwest::Client,
    events: reqwest::Client,
    base: String,
    token: Option<String>,
    /// For error messages: the socket path or host:port.
    target: String,
    unix: bool,
}

/// reqwest panics when it builds a client without a rustls crypto provider
/// (the updater plugin enables `rustls-no-provider`). Installs aws-lc-rs, once.
pub fn ensure_crypto_provider() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    });
}

impl DaemonClient {
    pub fn new(conn: &Connection) -> Result<Self, CommandError> {
        ensure_crypto_provider();
        let build = |b: reqwest::ClientBuilder| {
            b.no_proxy()
                .build()
                .map_err(|e| CommandError::new(CommandErrorCode::Internal, format!("can't set up the client: {e}")))
        };
        match conn {
            Connection::Unix { path } => Ok(Self {
                calls: build(reqwest::Client::builder().unix_socket(path.as_str()).timeout(CALL_TIMEOUT))?,
                events: build(reqwest::Client::builder().unix_socket(path.as_str()).read_timeout(SSE_READ_TIMEOUT))?,
                base: "http://sluiced".to_owned(),
                token: None,
                target: path.clone(),
                unix: true,
            }),
            Connection::Tcp { host, port, token } => {
                let host_part = if host.contains(':') && !host.starts_with('[') { format!("[{host}]") } else { host.clone() };
                Ok(Self {
                    calls: build(reqwest::Client::builder().timeout(CALL_TIMEOUT).connect_timeout(Duration::from_secs(10)))?,
                    events: build(
                        reqwest::Client::builder().read_timeout(SSE_READ_TIMEOUT).connect_timeout(Duration::from_secs(10)),
                    )?,
                    base: format!("http://{host_part}:{port}"),
                    token: token.clone(),
                    target: format!("{host_part}:{port}"),
                    unix: false,
                })
            }
        }
    }

    fn req(&self, client: &reqwest::Client, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        let r = client.request(method, format!("{}{}{path}", self.base, sluice_proto::API_PREFIX));
        match &self.token {
            Some(t) => r.bearer_auth(t),
            None => r,
        }
    }

    async fn send<T: serde::de::DeserializeOwned>(&self, r: reqwest::RequestBuilder) -> Result<T, CommandError> {
        let resp = r.send().await.map_err(|e| self.unreachable(&e))?;
        let status = resp.status();
        let bytes = resp.bytes().await.map_err(|e| self.unreachable(&e))?;
        if status.is_success() {
            let body: &[u8] = if bytes.is_empty() { b"null" } else { &bytes };
            serde_json::from_slice(body)
                .map_err(|e| CommandError::new(CommandErrorCode::Internal, format!("unexpected reply from the daemon: {e}")))
        } else {
            Err(match serde_json::from_slice::<ErrorBody>(&bytes) {
                Ok(b) => b.error.into(),
                Err(_) => CommandError::new(CommandErrorCode::Internal, format!("the daemon answered HTTP {status}")),
            })
        }
    }

    /// Turns a transport error into `daemon_unreachable` with a reason a
    /// person can act on.
    pub fn unreachable(&self, err: &reqwest::Error) -> CommandError {
        let io_kind = {
            let mut cur: Option<&(dyn std::error::Error + 'static)> = Some(err);
            let mut kind = None;
            while let Some(e) = cur {
                if let Some(io) = e.downcast_ref::<std::io::Error>() {
                    kind = Some(io.kind());
                    break;
                }
                cur = e.source();
            }
            kind
        };
        let t = &self.target;
        let message = match (self.unix, io_kind) {
            (true, Some(std::io::ErrorKind::PermissionDenied)) => format!(
                "Can't open {t}: permission denied. Your user has to be in the sluice group. \
                 If `sluicectl install` just added you, log out and back in once."
            ),
            (true, Some(std::io::ErrorKind::NotFound)) => format!(
                "{t} doesn't exist: the Sluice daemon isn't installed or isn't running. \
                 Install it with `sudo ./sluicectl install`."
            ),
            (true, Some(std::io::ErrorKind::ConnectionRefused)) => {
                format!("Nothing is listening on {t}: the Sluice daemon isn't running.")
            }
            (false, Some(std::io::ErrorKind::ConnectionRefused)) => format!("Nothing is listening on {t}."),
            _ if err.is_timeout() => format!("The daemon at {t} didn't answer in time."),
            _ => format!("Can't reach the daemon at {t}: {err}"),
        };
        CommandError::new(CommandErrorCode::DaemonUnreachable, message)
    }

    pub async fn health(&self) -> Result<Health, CommandError> {
        self.send(self.req(&self.calls, reqwest::Method::GET, "/health")).await
    }

    pub async fn list(&self) -> Result<Vec<Download>, CommandError> {
        self.send::<Downloads>(self.req(&self.calls, reqwest::Method::GET, "/downloads")).await.map(|d| d.downloads)
    }

    pub async fn add(&self, urls: Vec<String>) -> Result<Vec<Download>, CommandError> {
        let r = self.req(&self.calls, reqwest::Method::POST, "/downloads").json(&AddDownloads { urls });
        self.send::<Downloads>(r).await.map(|d| d.downloads)
    }

    pub async fn cancel(&self, id: &DownloadId) -> Result<Download, CommandError> {
        self.send(self.req(&self.calls, reqwest::Method::POST, &format!("/downloads/{}/cancel", enc(&id.0)))).await
    }

    pub async fn retry(&self, id: &DownloadId) -> Result<Download, CommandError> {
        self.send(self.req(&self.calls, reqwest::Method::POST, &format!("/downloads/{}/retry", enc(&id.0)))).await
    }

    pub async fn remove(&self, id: &DownloadId) -> Result<(), CommandError> {
        self.send::<serde_json::Value>(self.req(&self.calls, reqwest::Method::DELETE, &format!("/downloads/{}", enc(&id.0))))
            .await
            .map(drop)
    }

    pub async fn vpn(&self) -> Result<Vpn, CommandError> {
        self.send(self.req(&self.calls, reqwest::Method::GET, "/vpn")).await
    }

    /// Opens `/events` and calls `on_event` for each event until the stream
    /// ends or fails. Unknown event names are skipped, so a newer daemon
    /// doesn't break an older app.
    pub async fn stream_events(&self, mut on_event: impl FnMut(Event)) -> Result<(), CommandError> {
        let resp = self
            .req(&self.events, reqwest::Method::GET, "/events")
            .header("Accept", "text/event-stream")
            .send()
            .await
            .map_err(|e| self.unreachable(&e))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let bytes = resp.bytes().await.unwrap_or_default();
            return Err(match serde_json::from_slice::<ErrorBody>(&bytes) {
                Ok(b) => b.error.into(),
                Err(_) => CommandError::new(CommandErrorCode::Internal, format!("the daemon answered HTTP {status}")),
            });
        }
        let mut parser = SseParser::default();
        let mut body = resp.bytes_stream();
        while let Some(chunk) = body.next().await {
            let chunk = chunk.map_err(|e| self.unreachable(&e))?;
            for msg in parser.feed(&chunk) {
                match Event::parse(&msg.event, &msg.data) {
                    Ok(e) => on_event(e),
                    Err(sluice_proto::event::EventParseError::UnknownEvent(_)) => {}
                    Err(e) => log::warn!("bad event from the daemon: {e}"),
                }
            }
        }
        Err(CommandError::new(CommandErrorCode::DaemonUnreachable, "the daemon closed the event stream"))
    }
}

/// Percent-encodes a path segment.
fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }
        })
        .collect()
}
