//! `set-config` and `clear-config`.

use std::fs;
use std::io::Read;

use sluice_proto::ctl::{EXIT_INVALID_CONFIG, MAX_CONFIG_BYTES};
use sluice_proto::paths::{CONFIG_DIR, WG_CONFIG};

use crate::files::{DAEMON_UNIT, NETNS_UNIT};
use crate::sys::{Cmd, Context as _, Error, Result, Root, Runner, atomic_write};
use crate::wgconf;

/// Reads at most [`MAX_CONFIG_BYTES`] of UTF-8 from `input`.
pub fn read_limited(input: impl Read) -> Result<String> {
    let mut buf = Vec::new();
    input.take(MAX_CONFIG_BYTES as u64 + 1).read_to_end(&mut buf).ctx("reading the config from stdin")?;
    if buf.len() > MAX_CONFIG_BYTES {
        return Err(Error::with_code(EXIT_INVALID_CONFIG, format!("the config is larger than {MAX_CONFIG_BYTES} bytes")));
    }
    String::from_utf8(buf).map_err(|_| Error::with_code(EXIT_INVALID_CONFIG, "the config is not UTF-8 text"))
}

pub fn restart_services(r: &mut impl Runner) -> Result<()> {
    r.check(&Cmd::new("systemctl", &["restart", NETNS_UNIT, DAEMON_UNIT])).map(drop)
}

/// Validates `text`, writes the normalized config, restarts the services.
pub fn set_config(r: &mut impl Runner, root: &Root, text: &str) -> Result<()> {
    let cfg = wgconf::parse(text).map_err(|errs| {
        let lines: Vec<String> = errs.iter().map(ToString::to_string).collect();
        Error::with_code(EXIT_INVALID_CONFIG, lines.join("\n"))
    })?;
    let dir = root.path(CONFIG_DIR);
    ensure_private_dir(&dir)?;
    atomic_write(&root.path(WG_CONFIG), cfg.to_quick().as_bytes(), 0o600)?;
    restart_services(r)
}

pub fn clear_config(r: &mut impl Runner, root: &Root) -> Result<()> {
    let path = root.path(WG_CONFIG);
    match fs::remove_file(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).ctx(format!("removing {}", path.display())),
    }
    restart_services(r)
}

/// `/etc/sluice`, root only, even if tmpfiles hasn't run yet.
fn ensure_private_dir(dir: &std::path::Path) -> Result<()> {
    use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
    fs::DirBuilder::new().recursive(true).mode(0o700).create(dir).ctx(format!("creating {}", dir.display()))?;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).ctx(format!("securing {}", dir.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys::fake::Fake;
    use std::os::unix::fs::PermissionsExt as _;

    const PRIV: &str = "yAnz5TF+lXXJte14tji3zlMNq+hd2rYUIgJBgB3fBmk=";
    const PUB: &str = "xTIBA5rboUvnH4htodjb6e697QjLERt1NAB4mZqp8Dg=";

    fn conf() -> String {
        format!(
            "[Interface]\nPrivateKey = {PRIV}\nAddress = 10.2.0.2/32\n\
             [Peer]\nPublicKey = {PUB}\nAllowedIPs = 0.0.0.0/0\nEndpoint = 203.0.113.7:51820\n"
        )
    }

    #[test]
    fn set_writes_normalized_private_file_and_restarts() {
        let tmp = tempfile::tempdir().unwrap();
        let root = Root(tmp.path().to_owned());
        let mut f = Fake::default();
        set_config(&mut f, &root, &conf()).unwrap();
        let path = root.path(WG_CONFIG);
        let written = fs::read_to_string(&path).unwrap();
        assert!(written.contains("PersistentKeepalive = 25") && written.contains("DNS = 10.2.0.1"));
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(fs::metadata(root.path(CONFIG_DIR)).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(f.lines(), ["systemctl restart sluice-netns.service sluiced.service"]);
    }

    #[test]
    fn set_rejects_without_touching_anything() {
        let tmp = tempfile::tempdir().unwrap();
        let root = Root(tmp.path().to_owned());
        let mut f = Fake::default();
        let e = set_config(&mut f, &root, &format!("{}PostUp = rm -rf /\n", conf().replace("[Peer]", "PostUp = x\n[Peer]"))).unwrap_err();
        assert_eq!(e.code, EXIT_INVALID_CONFIG);
        assert!(!e.message.contains(PRIV));
        assert!(!root.path(WG_CONFIG).exists());
        assert!(f.ran.is_empty());
    }

    #[test]
    fn clear_removes_and_restarts() {
        let tmp = tempfile::tempdir().unwrap();
        let root = Root(tmp.path().to_owned());
        let mut f = Fake::default();
        set_config(&mut f, &root, &conf()).unwrap();
        clear_config(&mut f, &root).unwrap();
        assert!(!root.path(WG_CONFIG).exists());
        // Clearing twice is fine.
        clear_config(&mut f, &root).unwrap();
        assert_eq!(f.ran.len(), 3);
    }

    #[test]
    fn read_limited_caps_size() {
        assert_eq!(read_limited("abc".as_bytes()).unwrap(), "abc");
        let big = vec![b'a'; MAX_CONFIG_BYTES + 1];
        assert_eq!(read_limited(&big[..]).unwrap_err().code, EXIT_INVALID_CONFIG);
        assert_eq!(read_limited(&[0xff, 0xfe][..]).unwrap_err().code, EXIT_INVALID_CONFIG);
    }
}
