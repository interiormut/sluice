//! `install` and `uninstall`.

use std::fs;
use std::path::{Path, PathBuf};

use sluice_proto::paths::{CONFIG_DIR, DATA_DIR, GROUP, SLUICECTL_BIN, SLUICED_BIN, USER};

use crate::files::{DAEMON_UNIT, SYSTEM_FILES, SYSUSERS, TMPFILES};
use crate::files::NETNS_UNIT;
use crate::sys::{Cmd, Context as _, Error, Result, Root, Runner, atomic_write};

/// Who ran us through sudo or pkexec, to add to the `sluice` group.
#[derive(Debug, Clone, Default)]
pub struct Invoker {
    pub sudo_user: Option<String>,
    pub pkexec_uid: Option<String>,
}

impl Invoker {
    pub fn from_env() -> Self {
        Self {
            sudo_user: std::env::var("SUDO_USER").ok(),
            pkexec_uid: std::env::var("PKEXEC_UID").ok(),
        }
    }

    fn user_name(&self, r: &mut impl Runner) -> Option<String> {
        let name = match (&self.sudo_user, &self.pkexec_uid) {
            (Some(u), _) if !u.is_empty() => u.clone(),
            (_, Some(uid)) if uid.bytes().all(|b| b.is_ascii_digit()) && !uid.is_empty() => {
                r.check(&Cmd::new("id", &["-nu", uid])).ok()?.trim().to_owned()
            }
            _ => return None,
        };
        let plausible = !name.is_empty()
            && name != "root"
            && !name.starts_with('-')
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-$".contains(&b));
        plausible.then_some(name)
    }
}

/// Copies a binary into place atomically, unless it already is that file
/// (re-running the installed `sluicectl`, or after `update` placed it).
fn install_binary(src: &Path, dst: &Path) -> Result<()> {
    if let (Ok(a), Ok(b)) = (src.canonicalize(), dst.canonicalize())
        && a == b
    {
        return Ok(());
    }
    let data = fs::read(src).ctx(format!("reading {}", src.display()))?;
    atomic_write(dst, &data, 0o755)
}

/// `source_dir` holds the `sluiced` and `sluicectl` to install: the
/// directory the running `sluicectl` is in.
pub fn install(r: &mut impl Runner, root: &Root, source_dir: &Path, invoker: &Invoker) -> Result<Vec<String>> {
    let mut notes = Vec::new();
    let src_daemon = source_dir.join("sluiced");
    let src_ctl = source_dir.join("sluicectl");
    for p in [&src_daemon, &src_ctl] {
        if !p.is_file() {
            return Err(Error::new(format!(
                "{} not found; run install from the unpacked release, next to sluiced",
                p.display()
            )));
        }
    }

    for f in SYSTEM_FILES.iter().map(|f| root.path(f.path)).chain([root.path(SLUICED_BIN)]) {
        let dir = f.parent().expect("absolute paths have parents");
        fs::create_dir_all(dir).ctx(format!("creating {}", dir.display()))?;
    }
    install_binary(&src_daemon, &root.path(SLUICED_BIN))?;
    install_binary(&src_ctl, &root.path(SLUICECTL_BIN))?;
    for f in SYSTEM_FILES {
        atomic_write(&root.path(f.path), f.contents.as_bytes(), 0o644)?;
    }

    r.check(&Cmd::new("systemd-sysusers", &[SYSUSERS]))?;
    r.check(&Cmd::new("systemd-tmpfiles", &["--create", TMPFILES]))?;
    if let Some(user) = invoker.user_name(r) {
        let in_group = r
            .check(&Cmd::new("id", &["-nG", &user]))
            .map(|groups| groups.split_whitespace().any(|g| g == GROUP))
            .unwrap_or(false);
        if !in_group {
            r.check(&Cmd::new("usermod", &["-aG", GROUP, &user]))?;
            notes.push(format!(
                "Added {user} to the {GROUP} group. Log out and back in once so the app can reach the daemon."
            ));
        }
    } else {
        notes.push(format!("Add your desktop user to the {GROUP} group: usermod -aG {GROUP} <user>"));
    }
    r.check(&Cmd::new("systemctl", &["daemon-reload"]))?;
    r.check(&Cmd::new("systemctl", &["enable", NETNS_UNIT, DAEMON_UNIT]))?;
    // Starts them on a fresh install; restarts them on an upgrade.
    r.check(&Cmd::new("systemctl", &["restart", NETNS_UNIT, DAEMON_UNIT]))?;
    Ok(notes)
}

pub fn uninstall(r: &mut impl Runner, root: &Root, purge: bool) -> Result<Vec<String>> {
    let mut notes = Vec::new();
    r.try_run(&Cmd::new("systemctl", &["disable", "--now", DAEMON_UNIT, NETNS_UNIT]));
    let mut paths: Vec<PathBuf> = SYSTEM_FILES.iter().map(|f| root.path(f.path)).collect();
    paths.push(root.path(SLUICED_BIN));
    paths.push(root.path(SLUICECTL_BIN));
    for p in paths {
        match fs::remove_file(&p) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).ctx(format!("removing {}", p.display())),
        }
    }
    r.try_run(&Cmd::new("systemctl", &["daemon-reload"]));
    if purge {
        for d in [DATA_DIR, CONFIG_DIR] {
            let p = root.path(d);
            match fs::remove_dir_all(&p) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e).ctx(format!("removing {}", p.display())),
            }
        }
        r.try_run(&Cmd::new("userdel", &[USER]));
        r.try_run(&Cmd::new("groupdel", &[GROUP]));
    } else {
        notes.push(format!("Kept {DATA_DIR} (downloads) and {CONFIG_DIR} (WireGuard config). Use --purge to remove them."));
    }
    Ok(notes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys::fake::Fake;
    use std::os::unix::fs::PermissionsExt as _;

    fn release_dir() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("sluiced"), "daemon").unwrap();
        fs::write(d.path().join("sluicectl"), "ctl").unwrap();
        d
    }

    #[test]
    fn install_writes_everything_and_runs_steps() {
        let rel = release_dir();
        let tmp = tempfile::tempdir().unwrap();
        let root = Root(tmp.path().to_owned());
        let mut f = Fake::default();
        f.answer("id -nG alice", true, "alice wheel\n");
        let notes = install(&mut f, &root, rel.path(), &Invoker { sudo_user: Some("alice".into()), pkexec_uid: None }).unwrap();

        let bin = root.path(SLUICED_BIN);
        assert_eq!(fs::read_to_string(&bin).unwrap(), "daemon");
        assert_eq!(fs::metadata(&bin).unwrap().permissions().mode() & 0o777, 0o755);
        assert_eq!(fs::read_to_string(root.path(SLUICECTL_BIN)).unwrap(), "ctl");
        for sf in SYSTEM_FILES {
            let p = root.path(sf.path);
            assert_eq!(fs::read_to_string(&p).unwrap(), sf.contents);
            assert_eq!(fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o644);
        }
        assert_eq!(
            f.lines(),
            [
                "systemd-sysusers /etc/sysusers.d/sluice.conf",
                "systemd-tmpfiles --create /etc/tmpfiles.d/sluice.conf",
                "id -nG alice",
                "usermod -aG sluice alice",
                "systemctl daemon-reload",
                "systemctl enable sluice-netns.service sluiced.service",
                "systemctl restart sluice-netns.service sluiced.service",
            ]
        );
        assert!(notes[0].contains("Log out"));

        // Running it again (an upgrade) is fine and doesn't re-add the user.
        let mut f = Fake::default();
        f.answer("id -nG alice", true, "alice sluice\n");
        let notes = install(&mut f, &root, rel.path(), &Invoker { sudo_user: Some("alice".into()), pkexec_uid: None }).unwrap();
        assert!(notes.is_empty());
        assert!(!f.lines().iter().any(|l| l.starts_with("usermod")));
    }

    #[test]
    fn install_resolves_pkexec_uid() {
        let rel = release_dir();
        let tmp = tempfile::tempdir().unwrap();
        let mut f = Fake::default();
        f.answer("id -nu 1000", true, "bob\n");
        f.answer("id -nG bob", true, "bob\n");
        install(&mut f, &Root(tmp.path().to_owned()), rel.path(), &Invoker { sudo_user: None, pkexec_uid: Some("1000".into()) }).unwrap();
        assert!(f.lines().contains(&"usermod -aG sluice bob".to_owned()));
    }

    #[test]
    fn install_needs_both_binaries() {
        let rel = tempfile::tempdir().unwrap();
        fs::write(rel.path().join("sluicectl"), "ctl").unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let mut f = Fake::default();
        let e = install(&mut f, &Root(tmp.path().to_owned()), rel.path(), &Invoker::default()).unwrap_err();
        assert!(e.message.contains("sluiced not found"), "{e}");
        assert!(f.ran.is_empty());
    }

    #[test]
    fn install_from_installed_location_skips_copy() {
        let tmp = tempfile::tempdir().unwrap();
        let root = Root(tmp.path().to_owned());
        let bin_dir = root.path("/usr/local/bin");
        fs::create_dir_all(&bin_dir).unwrap();
        fs::write(bin_dir.join("sluiced"), "daemon").unwrap();
        fs::write(bin_dir.join("sluicectl"), "ctl").unwrap();
        install(&mut Fake::default(), &root, &bin_dir, &Invoker::default()).unwrap();
        assert_eq!(fs::read_to_string(bin_dir.join("sluiced")).unwrap(), "daemon");
    }

    #[test]
    fn uninstall_keeps_data_unless_purge() {
        let rel = release_dir();
        let tmp = tempfile::tempdir().unwrap();
        let root = Root(tmp.path().to_owned());
        install(&mut Fake::default(), &root, rel.path(), &Invoker::default()).unwrap();
        fs::create_dir_all(root.path(DATA_DIR)).unwrap();
        fs::write(root.path("/srv/sluice/file.zip"), "x").unwrap();
        fs::create_dir_all(root.path(CONFIG_DIR)).unwrap();

        let mut f = Fake::default();
        uninstall(&mut f, &root, false).unwrap();
        assert!(!root.path(SLUICED_BIN).exists());
        assert!(SYSTEM_FILES.iter().all(|sf| !root.path(sf.path).exists()));
        assert!(root.path("/srv/sluice/file.zip").exists());
        assert!(!f.lines().iter().any(|l| l.starts_with("userdel")));

        let mut f = Fake::default();
        uninstall(&mut f, &root, true).unwrap();
        assert!(!root.path(DATA_DIR).exists() && !root.path(CONFIG_DIR).exists());
        assert!(f.lines().contains(&"userdel sluice".to_owned()));
    }
}
