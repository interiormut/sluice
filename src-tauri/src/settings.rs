//! The saved connection (app config dir) and the TCP token (OS keyring).

use std::path::{Path, PathBuf};

use sluice_proto::app::{CommandError, CommandErrorCode, Connection};

const FILE: &str = "connection.json";
const KEYRING_SERVICE: &str = "local.sluice";

fn keyring_user(host: &str, port: u16) -> String {
    format!("daemon-token:{host}:{port}")
}

pub fn path(config_dir: &Path) -> PathBuf {
    config_dir.join(FILE)
}

/// The saved connection without its token, or the default Unix socket.
pub fn load(config_dir: &Path) -> Connection {
    std::fs::read(path(config_dir))
        .ok()
        .and_then(|b| serde_json::from_slice::<Connection>(&b).ok())
        .map(|c| c.without_token())
        .unwrap_or_default()
}

pub fn save(config_dir: &Path, conn: &Connection) -> Result<(), CommandError> {
    let err = |e: std::io::Error| CommandError::new(CommandErrorCode::Internal, format!("can't save the connection: {e}"));
    std::fs::create_dir_all(config_dir).map_err(err)?;
    let json = serde_json::to_vec_pretty(&conn.without_token()).expect("serializes");
    let p = path(config_dir);
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, json).map_err(err)?;
    std::fs::rename(&tmp, &p).map_err(err)
}

fn keyring_error(e: keyring::Error) -> CommandError {
    CommandError::new(CommandErrorCode::Internal, format!("the system keyring failed: {e}"))
}

pub fn token_get(host: &str, port: u16) -> Result<Option<String>, CommandError> {
    let entry = keyring::Entry::new(KEYRING_SERVICE, &keyring_user(host, port)).map_err(keyring_error)?;
    match entry.get_password() {
        Ok(t) => Ok(Some(t)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(keyring_error(e)),
    }
}

pub fn token_set(host: &str, port: u16, token: &str) -> Result<(), CommandError> {
    keyring::Entry::new(KEYRING_SERVICE, &keyring_user(host, port))
        .and_then(|e| e.set_password(token))
        .map_err(keyring_error)
}

/// The connection with its token filled in from the keyring.
pub fn with_token(conn: Connection) -> Result<Connection, CommandError> {
    match conn {
        Connection::Tcp { host, port, token: None } => {
            let token = token_get(&host, port)?;
            Ok(Connection::Tcp { host, port, token })
        }
        other => Ok(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_without_token() {
        let dir = std::env::temp_dir().join(format!("sluice-settings-test-{}", std::process::id()));
        assert_eq!(load(&dir), Connection::default());
        let c = Connection::Tcp { host: "10.0.0.2".into(), port: 7878, token: Some("secret".into()) };
        save(&dir, &c).unwrap();
        let text = std::fs::read_to_string(path(&dir)).unwrap();
        assert!(!text.contains("secret"));
        assert_eq!(load(&dir), c.without_token());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
