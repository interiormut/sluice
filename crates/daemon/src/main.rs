//! `sluiced`: the download daemon. Runs as `sluice` inside the `sluice`
//! network namespace. See `docs/api.md`, layer 1.

mod api;
mod config;
mod engine;
mod filename;
mod filter;
mod hosts;
mod net;
mod store;
mod vpn;

#[cfg(test)]
mod tests;

use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::sync::Arc;

use tokio::net::{TcpListener, UnixListener};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{Notify, broadcast, watch};

use crate::config::Config;
use crate::filter::Filter;
use crate::net::Net;

fn config_path() -> Result<PathBuf, String> {
    let mut args = std::env::args().skip(1);
    match (args.next().as_deref(), args.next()) {
        (None, _) => Ok(PathBuf::from(config::DEFAULT_PATH)),
        (Some("--config"), Some(p)) => Ok(PathBuf::from(p)),
        (Some("--version"), _) => {
            println!("sluiced {} (API v{})", env!("CARGO_PKG_VERSION"), sluice_proto::API_VERSION);
            std::process::exit(0);
        }
        _ => Err("usage: sluiced [--config PATH]".into()),
    }
}

#[tokio::main]
async fn main() {
    if let Err(e) = run().await {
        eprintln!("sluiced: {e}");
        std::process::exit(1);
    }
}

async fn run() -> Result<(), String> {
    let cfg = Arc::new(Config::load(&config_path()?)?);
    let net = Arc::new(Net::new(Filter::new(cfg.allow_ranges.clone())));
    let (events, _) = broadcast::channel(1024);
    let (vpn_tx, vpn_rx) = watch::channel(vpn::initial());
    let vpn_check = Arc::new(Notify::new());

    let records = store::load(&cfg.state_dir())?;
    let engine = engine::Engine::new(cfg.clone(), net.clone(), records, events.clone(), vpn_rx.clone(), vpn_check.clone());

    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
    let monitor = vpn::Monitor {
        status_path: cfg.netns_status.clone(),
        exit_ip_url: cfg.exit_ip_url.clone(),
        net: net.clone(),
        tx: vpn_tx,
        events: events.clone(),
        check_now: vpn_check,
        ready: Some(ready_tx),
    };
    tokio::spawn(monitor.run());
    // Listen only once the VPN state is real, so clients never see the
    // placeholder from before the first self-check.
    let _ = tokio::time::timeout(std::time::Duration::from_secs(10), ready_rx).await;
    tokio::spawn(engine.clone().run_scheduler());
    tokio::spawn(engine.clone().run_saver());

    let app = api::router(api::AppState { engine: engine.clone(), vpn: vpn_rx });
    if !cfg.unix_socket.is_empty() {
        let path = PathBuf::from(&cfg.unix_socket);
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).map_err(|e| format!("binding {}: {e}", path.display()))?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o660))
            .map_err(|e| format!("chmod {}: {e}", path.display()))?;
        let app = app.clone();
        tokio::spawn(async move {
            if let Err(e) = axum::serve(listener, app).await {
                eprintln!("unix socket server: {e}");
            }
        });
        eprintln!("listening on {}", path.display());
    }
    if let (Some(addr), Some(token)) = (cfg.tcp_listen, cfg.tcp_token.clone()) {
        let listener = TcpListener::bind(addr).await.map_err(|e| format!("binding {addr}: {e}"))?;
        let app = api::with_token(app.clone(), token);
        tokio::spawn(async move {
            if let Err(e) = axum::serve(listener, app).await {
                eprintln!("tcp server: {e}");
            }
        });
        eprintln!("listening on {addr} (token required)");
    }

    let mut term = signal(SignalKind::terminate()).map_err(|e| e.to_string())?;
    let mut int = signal(SignalKind::interrupt()).map_err(|e| e.to_string())?;
    tokio::select! {
        _ = term.recv() => {}
        _ = int.recv() => {}
    }
    engine.save().await;
    if !cfg.unix_socket.is_empty() {
        let _ = std::fs::remove_file(&cfg.unix_socket);
    }
    Ok(())
}
