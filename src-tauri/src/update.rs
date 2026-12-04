//! Updates: the app through Tauri's updater, then the daemon side through
//! `pkexec sluicectl update --to <version>`.
//!
//! Configured at build time: `SLUICE_RELEASE_REPO` (`owner/name`) and
//! `SLUICE_UPDATER_PUBKEY` (the Tauri updater's public key). Without them
//! the app never checks.

use serde::Serialize;
use sluice_proto::app::{CommandError, CommandErrorCode};
use tauri::{AppHandle, Runtime};
use tauri_plugin_updater::UpdaterExt as _;

pub const RELEASE_REPO: Option<&str> = option_env!("SLUICE_RELEASE_REPO");
pub const UPDATER_PUBKEY: Option<&str> = option_env!("SLUICE_UPDATER_PUBKEY");

pub fn configured() -> bool {
    RELEASE_REPO.is_some() && UPDATER_PUBKEY.is_some()
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub version: String,
    pub current_version: String,
    pub notes: Option<String>,
}

fn err(e: impl std::fmt::Display) -> CommandError {
    CommandError::new(CommandErrorCode::Internal, format!("update failed: {e}"))
}

async fn find<R: Runtime>(app: &AppHandle<R>) -> Result<Option<tauri_plugin_updater::Update>, CommandError> {
    let Some(repo) = RELEASE_REPO.filter(|_| configured()) else { return Ok(None) };
    let endpoint = format!("https://github.com/{repo}/releases/latest/download/latest.json");
    let url = endpoint.parse().map_err(err)?;
    app.updater_builder().endpoints(vec![url]).map_err(err)?.build().map_err(err)?.check().await.map_err(err)
}

/// `null` when there's no newer release, or when this build has no update
/// configuration.
pub async fn check<R: Runtime>(app: &AppHandle<R>) -> Result<Option<UpdateInfo>, CommandError> {
    Ok(find(app).await?.map(|u| UpdateInfo { version: u.version.clone(), current_version: u.current_version.clone(), notes: u.body.clone() }))
}

/// Installs the app update, updates the daemon side to the same version,
/// then restarts the app.
pub async fn install<R: Runtime>(app: &AppHandle<R>) -> Result<(), CommandError> {
    let update = find(app)
        .await?
        .ok_or_else(|| CommandError::new(CommandErrorCode::Conflict, "there is no update to install"))?;
    let version = update.version.clone();
    update.download_and_install(|_, _| {}, || {}).await.map_err(err)?;
    crate::vpnctl::pkexec(&["update", "--to", &version], None).await?;
    app.restart();
}
