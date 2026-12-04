//! `vpn_set_config` and `vpn_clear_config`: `pkexec sluicectl`, since the
//! daemon can't change anything outside its sandbox.

use std::process::Stdio;

use sluice_proto::app::{CommandError, CommandErrorCode};
use sluice_proto::ctl::{EXIT_INVALID_CONFIG, EXIT_NOT_ROOT, EXIT_OK, MAX_CONFIG_BYTES, PKEXEC_AUTH_FAILED, PKEXEC_CANNOT_AUTH};
use sluice_proto::paths::SLUICECTL_BIN;
use tokio::io::AsyncWriteExt as _;

/// Maps `pkexec sluicectl`'s exit code and stderr to a command result.
pub fn map_exit(code: Option<i32>, stderr: &str) -> Result<(), CommandError> {
    let lines: Vec<&str> = stderr
        .lines()
        .map(|l| l.strip_prefix("sluicectl: ").unwrap_or(l).trim())
        .filter(|l| !l.is_empty())
        .collect();
    let detail = lines.join("\n");
    match code {
        Some(EXIT_OK) => Ok(()),
        Some(PKEXEC_AUTH_FAILED) => {
            Err(CommandError::new(CommandErrorCode::AuthCanceled, "The password prompt was dismissed; nothing was changed."))
        }
        Some(PKEXEC_CANNOT_AUTH) => Err(CommandError::new(
            CommandErrorCode::Internal,
            "Couldn't ask for a password: no polkit authentication agent is running.",
        )),
        Some(EXIT_INVALID_CONFIG) => Err(CommandError::new(CommandErrorCode::InvalidConfig, detail)),
        Some(EXIT_NOT_ROOT) => Err(CommandError::new(CommandErrorCode::Internal, "sluicectl didn't run as root.")),
        _ if detail.is_empty() => Err(CommandError::new(CommandErrorCode::Internal, "sluicectl failed.")),
        _ => Err(CommandError::new(CommandErrorCode::Internal, detail)),
    }
}

/// Runs `pkexec /usr/local/bin/sluicectl <args>` with `stdin`. The absolute
/// path matters: the polkit action is bound to it.
pub async fn pkexec(args: &[&str], stdin: Option<&[u8]>) -> Result<(), CommandError> {
    let mut cmd = tokio::process::Command::new("pkexec");
    cmd.arg(SLUICECTL_BIN)
        .args(args)
        .stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| {
        CommandError::new(CommandErrorCode::Internal, format!("can't run pkexec: {e}. Is polkit installed?"))
    })?;
    if let Some(data) = stdin {
        let mut pipe = child.stdin.take().expect("piped");
        pipe.write_all(data)
            .await
            .map_err(|e| CommandError::new(CommandErrorCode::Internal, format!("can't pass the config to sluicectl: {e}")))?;
    }
    let out = child
        .wait_with_output()
        .await
        .map_err(|e| CommandError::new(CommandErrorCode::Internal, format!("pkexec failed: {e}")))?;
    map_exit(out.status.code(), &String::from_utf8_lossy(&out.stderr))
}

/// Reads the `.conf` the user picked, as the user, with the size cap.
pub async fn read_config(path: &str) -> Result<Vec<u8>, CommandError> {
    let meta = tokio::fs::metadata(path)
        .await
        .map_err(|e| CommandError::new(CommandErrorCode::InvalidConfig, format!("can't read {path}: {e}")))?;
    if meta.len() > MAX_CONFIG_BYTES as u64 {
        return Err(CommandError::new(CommandErrorCode::InvalidConfig, "the file is too large to be a WireGuard config"));
    }
    tokio::fs::read(path)
        .await
        .map_err(|e| CommandError::new(CommandErrorCode::InvalidConfig, format!("can't read {path}: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_codes() {
        assert!(map_exit(Some(0), "").is_ok());
        assert_eq!(map_exit(Some(126), "").unwrap_err().code, CommandErrorCode::AuthCanceled);
        assert_eq!(map_exit(Some(127), "").unwrap_err().code, CommandErrorCode::Internal);
        let e = map_exit(Some(3), "sluicectl: line 4: `PostUp` is not allowed\nline 9: [Peer] has no `Endpoint`\n").unwrap_err();
        assert_eq!(e.code, CommandErrorCode::InvalidConfig);
        assert_eq!(e.message, "line 4: `PostUp` is not allowed\nline 9: [Peer] has no `Endpoint`");
        let e = map_exit(Some(1), "sluicectl: `systemctl restart` failed\n").unwrap_err();
        assert_eq!((e.code, e.message.as_str()), (CommandErrorCode::Internal, "`systemctl restart` failed"));
        assert_eq!(map_exit(None, "").unwrap_err().code, CommandErrorCode::Internal);
    }
}
