//! Daemon config: `/etc/sluiced.toml`, `root:sluice`, mode `0640`. Optional;
//! every key has a default. Not part of the API contract.
//!
//! It can't live in `/etc/sluice`, which is root-only (`0700`) because it
//! holds the WireGuard private key.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use sluice_proto::paths;

use crate::filter::IpNet;

pub const DEFAULT_PATH: &str = "/etc/sluiced.toml";

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Config {
    /// Where files are saved. Must be writable under the unit's sandbox
    /// (`ReadWritePaths=/srv/sluice`).
    pub download_dir: PathBuf,
    /// Downloads that run at the same time.
    pub concurrency: usize,
    /// Fetched through the tunnel to show the exit IP.
    pub exit_ip_url: String,
    /// The Unix socket. Empty string disables it.
    pub unix_socket: String,
    /// TCP listener; off unless set. Requires `tcp_token`.
    pub tcp_listen: Option<SocketAddr>,
    pub tcp_token: Option<String>,
    /// Address ranges to allow despite target filtering, e.g. `"10.2.0.0/16"`.
    pub allow_ranges: Vec<IpNet>,
    /// Written by `sluicectl netns`.
    pub netns_status: PathBuf,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            download_dir: PathBuf::from(paths::DATA_DIR),
            concurrency: 3,
            exit_ip_url: "https://ifconfig.me/ip".to_owned(),
            unix_socket: paths::DEFAULT_SOCKET.to_owned(),
            tcp_listen: None,
            tcp_token: None,
            allow_ranges: Vec::new(),
            netns_status: PathBuf::from(paths::NETNS_STATUS),
        }
    }
}

impl Config {
    /// Loads the file, or the defaults if it doesn't exist.
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(format!("reading {}: {e}", path.display())),
        };
        let cfg: Self = toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        cfg.validate().map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(cfg)
    }

    fn validate(&self) -> Result<(), String> {
        if self.concurrency == 0 || self.concurrency > 32 {
            return Err("concurrency must be between 1 and 32".into());
        }
        match (&self.tcp_listen, &self.tcp_token) {
            (Some(_), None) => return Err("tcp_listen needs tcp_token".into()),
            (Some(_), Some(t)) if t.len() < 32 => return Err("tcp_token must be at least 32 characters".into()),
            _ => {}
        }
        let u = url::Url::parse(&self.exit_ip_url).map_err(|e| format!("exit_ip_url: {e}"))?;
        if !matches!(u.scheme(), "http" | "https") {
            return Err("exit_ip_url must be http or https".into());
        }
        if self.unix_socket.is_empty() && self.tcp_listen.is_none() {
            return Err("no listener: set unix_socket or tcp_listen".into());
        }
        Ok(())
    }

    /// Queue file and other daemon state, inside the download folder.
    pub fn state_dir(&self) -> PathBuf {
        self.download_dir.join(".sluice")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_parsing() {
        let c = Config::default();
        assert_eq!(c.download_dir, PathBuf::from("/srv/sluice"));
        assert!(c.validate().is_ok());
        let c: Config = toml::from_str(
            "concurrency = 2\nallow_ranges = [\"10.2.0.0/16\"]\ntcp_listen = \"127.0.0.1:7878\"\ntcp_token = \"0123456789abcdef0123456789abcdef\"\n",
        )
        .unwrap();
        assert!(c.validate().is_ok());
        assert_eq!(c.allow_ranges.len(), 1);
        assert!(toml::from_str::<Config>("bogus = 1").is_err());
        let c: Config = toml::from_str("tcp_listen = \"127.0.0.1:7878\"").unwrap();
        assert!(c.validate().is_err());
    }
}
