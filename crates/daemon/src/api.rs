//! Layer 1: the HTTP API.

use std::convert::Infallible;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{delete, get, post};
use futures_util::Stream;
use sluice_proto::{AddDownloads, ApiError, DownloadId, Downloads, ErrorBody, ErrorCode, Event, Health, Vpn};
use subtle::ConstantTimeEq as _;
use tokio::sync::{broadcast, watch};

use crate::engine::Engine;

#[derive(Clone)]
pub struct AppState {
    pub engine: Arc<Engine>,
    pub vpn: watch::Receiver<Vpn>,
}

pub struct ApiErr(pub ApiError);

impl From<ApiError> for ApiErr {
    fn from(e: ApiError) -> Self {
        Self(e)
    }
}

impl IntoResponse for ApiErr {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.0.code.http_status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        (status, Json(ErrorBody::from(self.0))).into_response()
    }
}

type ApiResult<T> = Result<T, ApiErr>;

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/api/v1/health", get(health))
        .route("/api/v1/downloads", get(list).post(add))
        .route("/api/v1/downloads/{id}/cancel", post(cancel))
        .route("/api/v1/downloads/{id}/retry", post(retry))
        .route("/api/v1/downloads/{id}", delete(remove))
        .route("/api/v1/events", get(events))
        .route("/api/v1/vpn", get(vpn))
        .fallback(|| async { ApiErr(ApiError::new(ErrorCode::NotFound, "no such endpoint")) })
        .method_not_allowed_fallback(|| async { ApiErr(ApiError::new(ErrorCode::NotFound, "no such endpoint")) })
        .with_state(state)
}

/// The TCP listener's router: the same API behind a bearer token.
pub fn with_token(router: Router, token: String) -> Router {
    let token: Arc<str> = token.into();
    router.layer(middleware::from_fn(move |req: Request, next: Next| {
        let token = token.clone();
        async move {
            let given = req
                .headers()
                .get(header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.strip_prefix("Bearer "))
                .unwrap_or("");
            if bool::from(given.as_bytes().ct_eq(token.as_bytes())) {
                next.run(req).await
            } else {
                ApiErr(ApiError::new(ErrorCode::Unauthorized, "missing or wrong token")).into_response()
            }
        }
    }))
}

async fn health() -> Json<Health> {
    Json(Health { version: env!("CARGO_PKG_VERSION").to_owned(), api: sluice_proto::API_VERSION })
}

async fn list(State(s): State<AppState>) -> Json<Downloads> {
    Json(Downloads { downloads: s.engine.list() })
}

async fn add(State(s): State<AppState>, headers: HeaderMap, body: Bytes) -> ApiResult<(StatusCode, Json<Downloads>)> {
    let is_json = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(';').next().is_some_and(|m| m.trim().eq_ignore_ascii_case("application/json")));
    let req: AddDownloads = (if is_json { serde_json::from_slice(&body).ok() } else { None }).ok_or_else(|| {
        ApiError::new(ErrorCode::InvalidUrl, r#"the body must be JSON like {"urls": ["https://…"]}"#)
    })?;
    let downloads = s.engine.add(&req.urls)?;
    Ok((StatusCode::CREATED, Json(Downloads { downloads })))
}

async fn cancel(State(s): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<sluice_proto::Download>> {
    Ok(Json(s.engine.cancel(&DownloadId(id))?))
}

async fn retry(State(s): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<sluice_proto::Download>> {
    Ok(Json(s.engine.retry(&DownloadId(id))?))
}

async fn remove(State(s): State<AppState>, Path(id): Path<String>) -> ApiResult<StatusCode> {
    s.engine.remove(&DownloadId(id))?;
    Ok(StatusCode::NO_CONTENT)
}

async fn vpn(State(s): State<AppState>) -> Json<Vpn> {
    Json(s.vpn.borrow().clone())
}

fn sse(e: &Event, seq: &AtomicU64) -> SseEvent {
    SseEvent::default().event(e.name()).id(seq.fetch_add(1, Ordering::Relaxed).to_string()).data(e.data())
}

/// `snapshot` and `vpn` first, then every change. A client that falls too
/// far behind gets a fresh `snapshot` and `vpn` instead of the missed events.
async fn events(State(s): State<AppState>) -> Sse<impl Stream<Item = Result<SseEvent, Infallible>>> {
    struct St {
        engine: Arc<Engine>,
        vpn: watch::Receiver<Vpn>,
        rx: broadcast::Receiver<Event>,
        pending: Vec<Event>,
        seq: AtomicU64,
    }
    let initial = |engine: &Engine, vpn: &watch::Receiver<Vpn>| {
        let (downloads, rx) = engine.subscribe();
        // Reversed: popped from the end.
        (vec![Event::Vpn(vpn.borrow().clone()), Event::Snapshot(Downloads { downloads })], rx)
    };
    let (pending, rx) = initial(&s.engine, &s.vpn);
    let st = St { engine: s.engine.clone(), vpn: s.vpn.clone(), rx, pending, seq: AtomicU64::new(1) };
    let stream = futures_util::stream::unfold(st, move |mut st| async move {
        loop {
            if let Some(e) = st.pending.pop() {
                let ev = sse(&e, &st.seq);
                return Some((Ok(ev), st));
            }
            match st.rx.recv().await {
                Ok(e) => {
                    let ev = sse(&e, &st.seq);
                    return Some((Ok(ev), st));
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    let (pending, rx) = initial(&st.engine, &st.vpn);
                    st.pending = pending;
                    st.rx = rx;
                }
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    });
    Sse::new(stream).keep_alive(KeepAlive::default())
}
