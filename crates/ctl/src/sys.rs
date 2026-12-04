//! Running commands, writing files atomically, and errors.

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write as _};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use sluice_proto::ctl::{EXIT_FAILED, EXIT_NOT_ROOT};

/// A failure with the exit code `sluicectl` should end with.
#[derive(Debug)]
pub struct Error {
    pub code: i32,
    pub message: String,
}

impl Error {
    pub fn new(message: impl Into<String>) -> Self {
        Self { code: EXIT_FAILED, message: message.into() }
    }

    pub fn with_code(code: i32, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Adds context to I/O errors: `Err(e).ctx("writing /etc/x")`.
pub trait Context<T> {
    fn ctx(self, what: impl fmt::Display) -> Result<T>;
}

impl<T, E: fmt::Display> Context<T> for std::result::Result<T, E> {
    fn ctx(self, what: impl fmt::Display) -> Result<T> {
        self.map_err(|e| Error::new(format!("{what}: {e}")))
    }
}

pub fn require_root() -> Result<()> {
    // SAFETY: geteuid has no preconditions and can't fail.
    if unsafe { libc::geteuid() } == 0 {
        Ok(())
    } else {
        Err(Error::with_code(EXIT_NOT_ROOT, "this command must run as root (use sudo or pkexec)"))
    }
}

/// A command to run. `stdin` is never shown by `Debug` or `Display`: it can
/// hold a private key.
#[derive(Clone, PartialEq, Eq)]
pub struct Cmd {
    pub program: String,
    pub args: Vec<String>,
    pub stdin: Option<Vec<u8>>,
}

impl Cmd {
    pub fn new(program: &str, args: &[&str]) -> Self {
        Self {
            program: program.to_owned(),
            args: args.iter().map(|a| (*a).to_owned()).collect(),
            stdin: None,
        }
    }

    pub fn stdin(mut self, data: impl Into<Vec<u8>>) -> Self {
        self.stdin = Some(data.into());
        self
    }
}

impl fmt::Display for Cmd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.program)?;
        for a in &self.args {
            write!(f, " {a}")?;
        }
        if self.stdin.is_some() {
            f.write_str(" <stdin>")?;
        }
        Ok(())
    }
}

impl fmt::Debug for Cmd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Cmd({self})")
    }
}

#[derive(Debug, Clone, Default)]
pub struct Output {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

pub trait Runner {
    /// Runs the command to completion. `Err` only when it couldn't start.
    fn run(&mut self, cmd: &Cmd) -> io::Result<Output>;

    /// Runs the command and fails unless it exits 0. Returns stdout.
    fn check(&mut self, cmd: &Cmd) -> Result<String> {
        let out = self.run(cmd).ctx(format!("running `{cmd}`"))?;
        if out.success {
            Ok(out.stdout)
        } else {
            let err = out.stderr.trim();
            Err(Error::new(if err.is_empty() {
                format!("`{cmd}` failed")
            } else {
                format!("`{cmd}` failed: {err}")
            }))
        }
    }

    /// Runs the command and ignores failure, for best-effort cleanup.
    fn try_run(&mut self, cmd: &Cmd) -> bool {
        matches!(self.run(cmd), Ok(o) if o.success)
    }
}

/// Runs real processes.
pub struct System;

impl Runner for System {
    fn run(&mut self, cmd: &Cmd) -> io::Result<Output> {
        let mut c = Command::new(&cmd.program);
        c.args(&cmd.args)
            .stdin(if cmd.stdin.is_some() { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = c.spawn()?;
        if let Some(data) = &cmd.stdin {
            let mut stdin = child.stdin.take().expect("piped");
            stdin.write_all(data)?;
        }
        let out = child.wait_with_output()?;
        Ok(Output {
            success: out.status.success(),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        })
    }
}

/// Writes `data` to `path` atomically: a temporary file in the same
/// directory, fsynced, then renamed over the target, then the directory
/// fsynced. The file has `mode` from the start, so it's never briefly
/// readable by others.
pub fn atomic_write(path: &Path, data: &[u8], mode: u32) -> Result<()> {
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let name = path.file_name().ok_or_else(|| Error::new(format!("{}: not a file path", path.display())))?;
    let tmp = dir.join(format!(".{}.tmp-{}", name.to_string_lossy(), std::process::id()));
    let _ = fs::remove_file(&tmp);
    let result = (|| -> io::Result<()> {
        let mut f = OpenOptions::new().write(true).create_new(true).mode(mode).open(&tmp)?;
        // The umask may have narrowed the mode; set it exactly.
        f.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(mode))?;
        f.write_all(data)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, path)?;
        File::open(dir)?.sync_all()
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result.ctx(format!("writing {}", path.display()))
}

/// Maps absolute system paths under a prefix, so install and friends can be
/// tested in a temporary directory. The prefix is `/` in real use.
#[derive(Debug, Clone)]
pub struct Root(pub PathBuf);

impl Root {
    pub fn system() -> Self {
        Self(PathBuf::from("/"))
    }

    pub fn path(&self, abs: impl AsRef<Path>) -> PathBuf {
        let abs = abs.as_ref();
        self.0.join(abs.strip_prefix("/").unwrap_or(abs))
    }
}

#[cfg(test)]
pub mod fake {
    use super::*;

    /// Records commands and answers them from a script of
    /// `(prefix, output)` pairs; unmatched commands succeed with no output.
    #[derive(Default)]
    pub struct Fake {
        pub ran: Vec<Cmd>,
        pub answers: Vec<(String, Output)>,
    }

    impl Fake {
        pub fn answer(&mut self, prefix: &str, success: bool, stdout: &str) {
            self.answers.push((
                prefix.to_owned(),
                Output { success, stdout: stdout.to_owned(), stderr: String::new() },
            ));
        }

        pub fn lines(&self) -> Vec<String> {
            self.ran.iter().map(ToString::to_string).collect()
        }
    }

    impl Runner for Fake {
        fn run(&mut self, cmd: &Cmd) -> io::Result<Output> {
            self.ran.push(cmd.clone());
            let line = cmd.to_string();
            Ok(self
                .answers
                .iter()
                .find(|(p, _)| line.starts_with(p.as_str()))
                .map(|(_, o)| o.clone())
                .unwrap_or(Output { success: true, ..Default::default() }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

    #[test]
    fn atomic_write_replaces_with_exact_mode() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("wg.conf");
        fs::write(&p, "old").unwrap();
        atomic_write(&p, b"new", 0o600).unwrap();
        assert_eq!(fs::read_to_string(&p).unwrap(), "new");
        assert_eq!(fs::metadata(&p).unwrap().permissions().mode() & 0o7777, 0o600);
        // No temporary files left behind.
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn cmd_display_hides_stdin() {
        let c = Cmd::new("wg", &["setconf", "x", "/dev/stdin"]).stdin("PrivateKey = secret");
        assert_eq!(c.to_string(), "wg setconf x /dev/stdin <stdin>");
        assert!(!format!("{c:?}").contains("secret"));
    }

    #[test]
    fn root_maps_paths() {
        let r = Root(PathBuf::from("/tmp/x"));
        assert_eq!(r.path("/etc/sluice/wg.conf"), PathBuf::from("/tmp/x/etc/sluice/wg.conf"));
        assert_eq!(Root::system().path("/etc/a"), PathBuf::from("/etc/a"));
    }
}
