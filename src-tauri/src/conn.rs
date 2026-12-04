//! Keeps one connection to the daemon: checks `health`, holds the SSE
//! stream, re-emits its events, and reconnects with backoff.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use sluice_proto::app::{CommandError, CommandErrorCode, Connection, ConnectionState, events};
use sluice_proto::{API_VERSION, Event};
use tokio::sync::oneshot;

use crate::client::DaemonClient;

/// Where events go: the Tauri app in real use, a recorder in tests.
pub type Emit = Arc<dyn Fn(&str, serde_json::Value) + Send + Sync>;

const BACKOFF_FIRST: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(30);

struct Inner {
    client: Option<DaemonClient>,
    state: ConnectionState,
    task: Option<tauri::async_runtime::JoinHandle<()>>,
}

#[derive(Clone)]
pub struct Manager {
    inner: Arc<Mutex<Inner>>,
    emit: Emit,
}

impl Manager {
    pub fn new(emit: Emit) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner { client: None, state: ConnectionState::Disconnected, task: None })),
            emit,
        }
    }

    pub fn state(&self) -> ConnectionState {
        self.inner.lock().expect("not poisoned").state.clone()
    }

    /// The client for commands, whether or not the event stream is up.
    pub fn client(&self) -> Result<DaemonClient, CommandError> {
        self.inner
            .lock()
            .expect("not poisoned")
            .client
            .clone()
            .ok_or_else(|| CommandError::new(CommandErrorCode::DaemonUnreachable, "no daemon connection is set up"))
    }

    fn set_state(&self, state: ConnectionState) {
        let mut inner = self.inner.lock().expect("not poisoned");
        if inner.state != state {
            inner.state = state.clone();
            drop(inner);
            (self.emit)(events::CONNECTION_STATE, serde_json::to_value(&state).expect("serializes"));
        }
    }

    /// Replaces the connection and returns the result of the first attempt.
    pub async fn connect(&self, conn: Connection) -> ConnectionState {
        let (first_tx, first_rx) = oneshot::channel();
        {
            let mut inner = self.inner.lock().expect("not poisoned");
            if let Some(t) = inner.task.take() {
                t.abort();
            }
            match DaemonClient::new(&conn) {
                Ok(c) => inner.client = Some(c.clone()),
                Err(e) => {
                    inner.client = None;
                    drop(inner);
                    let state = ConnectionState::Error { message: e.message };
                    self.set_state(state.clone());
                    return state;
                }
            }
            let me = self.clone();
            let client = inner.client.clone().expect("set above");
            inner.task = Some(tauri::async_runtime::spawn(async move { me.run(client, Some(first_tx)).await }));
        }
        first_rx.await.unwrap_or_else(|_| self.state())
    }

    async fn run(self, client: DaemonClient, mut first: Option<oneshot::Sender<ConnectionState>>) {
        let mut delay = BACKOFF_FIRST;
        loop {
            self.set_state(ConnectionState::Connecting);
            let state = match client.health().await {
                Ok(h) if h.api != API_VERSION => ConnectionState::Error {
                    message: format!(
                        "Update needed: the daemon is version {} (API v{}), this app speaks API v{API_VERSION}.",
                        h.version, h.api
                    ),
                },
                Ok(h) => ConnectionState::Connected { daemon_version: h.version },
                Err(e) => ConnectionState::Error { message: e.message },
            };
            let connected = matches!(state, ConnectionState::Connected { .. });
            self.set_state(state.clone());
            if let Some(tx) = first.take() {
                let _ = tx.send(state);
            }
            if connected {
                let emit = self.emit.clone();
                let result = client.stream_events(|e| forward(&emit, e)).await;
                delay = BACKOFF_FIRST;
                if let Err(e) = result {
                    self.set_state(ConnectionState::Error { message: e.message });
                }
            }
            tokio::time::sleep(delay).await;
            delay = (delay * 2).min(BACKOFF_MAX);
        }
    }
}

/// Layer-1 events to layer-2 events. The snapshot is unwrapped to a plain
/// `Download[]`.
fn forward(emit: &Emit, e: Event) {
    let (name, payload) = match e {
        Event::Snapshot(d) => (events::DOWNLOADS_SNAPSHOT, serde_json::to_value(d.downloads)),
        Event::Upsert(d) => (events::DOWNLOADS_UPSERT, serde_json::to_value(d)),
        Event::Remove(r) => (events::DOWNLOADS_REMOVE, serde_json::to_value(r)),
        Event::Vpn(v) => (events::VPN_STATUS, serde_json::to_value(v)),
    };
    emit(name, payload.expect("serializes"));
}
