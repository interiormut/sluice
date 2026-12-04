//! The Sluice app's Rust side: a client for `sluiced`, the layer-2 commands
//! and events from `docs/api.md`, VPN config changes through pkexec, and
//! updates.

mod client;
mod conn;
mod settings;
mod sse;
mod update;
mod vpnctl;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use sluice_proto::app::{CommandError, Connection, ConnectionState};
use sluice_proto::{Download, DownloadId, Vpn};
use tauri::{AppHandle, Emitter as _, Manager as _, State};

struct App {
    conn: conn::Manager,
    config_dir: PathBuf,
}

type CmdResult<T> = Result<T, CommandError>;

#[tauri::command]
fn connection_get(app: State<'_, App>) -> Connection {
    settings::load(&app.config_dir)
}

/// Extra to the contract: the current state, for a UI that starts after the
/// first `connection://state` event.
#[tauri::command]
fn connection_state(app: State<'_, App>) -> ConnectionState {
    app.conn.state()
}

#[tauri::command]
async fn connection_set(app: State<'_, App>, connection: Connection) -> CmdResult<ConnectionState> {
    if let Connection::Tcp { host, port, token: Some(t) } = &connection {
        settings::token_set(host, *port, t)?;
    }
    settings::save(&app.config_dir, &connection)?;
    // A TCP connection saved without a token keeps the one in the keyring.
    let full = settings::with_token(connection)?;
    Ok(app.conn.connect(full).await)
}

#[tauri::command]
async fn downloads_list(app: State<'_, App>) -> CmdResult<Vec<Download>> {
    app.conn.client()?.list().await
}

#[tauri::command]
async fn downloads_add(app: State<'_, App>, urls: Vec<String>) -> CmdResult<Vec<Download>> {
    app.conn.client()?.add(urls).await
}

#[tauri::command]
async fn download_cancel(app: State<'_, App>, id: String) -> CmdResult<Download> {
    app.conn.client()?.cancel(&DownloadId(id)).await
}

#[tauri::command]
async fn download_retry(app: State<'_, App>, id: String) -> CmdResult<Download> {
    app.conn.client()?.retry(&DownloadId(id)).await
}

#[tauri::command]
async fn download_remove(app: State<'_, App>, id: String) -> CmdResult<()> {
    app.conn.client()?.remove(&DownloadId(id)).await
}

#[tauri::command]
async fn vpn_status(app: State<'_, App>) -> CmdResult<Vpn> {
    app.conn.client()?.vpn().await
}

/// Waits for the daemon to come back after `sluicectl` restarted it, then
/// returns its VPN status.
async fn vpn_after_restart(app: &App) -> CmdResult<Vpn> {
    let client = app.conn.client()?;
    // Give systemd a moment to stop the old daemon first.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        match client.vpn().await {
            Ok(v) => return Ok(v),
            Err(e) if Instant::now() >= deadline => return Err(e),
            Err(_) => tokio::time::sleep(Duration::from_millis(500)).await,
        }
    }
}

#[tauri::command]
async fn vpn_set_config(app: State<'_, App>, path: String) -> CmdResult<Vpn> {
    let data = vpnctl::read_config(&path).await?;
    vpnctl::pkexec(&["set-config"], Some(&data)).await?;
    vpn_after_restart(&app).await
}

#[tauri::command]
async fn vpn_clear_config(app: State<'_, App>) -> CmdResult<Vpn> {
    vpnctl::pkexec(&["clear-config"], None).await?;
    vpn_after_restart(&app).await
}

/// Extra to the contract: `null` when there's nothing to install.
#[tauri::command]
async fn update_check(app: AppHandle) -> CmdResult<Option<update::UpdateInfo>> {
    update::check(&app).await
}

/// Extra to the contract: app update, then `pkexec sluicectl update`, then
/// restart.
#[tauri::command]
async fn update_install(app: AppHandle) -> CmdResult<()> {
    update::install(&app).await
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    client::ensure_crypto_provider();
    let mut builder = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_process::init());
    if let Some(key) = update::UPDATER_PUBKEY.filter(|_| update::configured()) {
        builder = builder.plugin(tauri_plugin_updater::Builder::new().pubkey(key).build());
    }
    builder
        .setup(|app| {
            if cfg!(debug_assertions) {
                app.handle().plugin(tauri_plugin_log::Builder::default().level(log::LevelFilter::Info).build())?;
            }
            let handle = app.handle().clone();
            let emit: conn::Emit = Arc::new(move |name, payload| {
                if let Err(e) = handle.emit(name, payload) {
                    log::warn!("emitting {name}: {e}");
                }
            });
            let config_dir = app.path().app_config_dir()?;
            let manager = conn::Manager::new(emit);
            app.manage(App { conn: manager.clone(), config_dir: config_dir.clone() });
            tauri::async_runtime::spawn(async move {
                let saved = settings::load(&config_dir);
                let conn = settings::with_token(saved.clone()).unwrap_or_else(|e| {
                    log::warn!("{e}");
                    saved
                });
                manager.connect(conn).await;
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            connection_get,
            connection_state,
            connection_set,
            downloads_list,
            downloads_add,
            download_cancel,
            download_retry,
            download_remove,
            vpn_status,
            vpn_set_config,
            vpn_clear_config,
            update_check,
            update_install,
        ])
        .run(tauri::generate_context!())
        .expect("error while building tauri application");
}

#[cfg(test)]
mod tests;

