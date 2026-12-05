//! `update`: fetch a release from GitHub, check it, install it.
//!
//! Release layout (the release pipeline must match):
//! - `https://github.com/<repo>/releases/download/v<version>/` holds
//! - `sluice-<version>-linux-<arch>.tar.gz`: a flat tarball with exactly the
//!   regular files `sluiced` and `sluicectl`;
//! - `SHA256SUMS`: `sha256sum` output covering the tarball;
//! - `SHA256SUMS.minisig`: a minisign signature over `SHA256SUMS`.
//!
//! The repository and the minisign public key are build-time inputs
//! (`SLUICE_RELEASE_REPO`, `SLUICE_UPDATE_PUBKEY`). A build without them
//! refuses to update.

use std::io::Read;
use std::os::unix::process::CommandExt as _;
use std::path::Path;
use std::time::Duration;

use sha2::{Digest as _, Sha256};
use sluice_proto::paths::{BIN_DIR, SLUICECTL_BIN};

use crate::sys::{Context as _, Error, Result, atomic_write};

pub const RELEASE_REPO: Option<&str> = option_env!("SLUICE_RELEASE_REPO");
pub const UPDATE_PUBKEY: Option<&str> = option_env!("SLUICE_UPDATE_PUBKEY");

const MAX_SUMS: u64 = 64 * 1024;
const MAX_TARBALL: u64 = 256 * 1024 * 1024;
const MAX_BINARY: u64 = 128 * 1024 * 1024;
const BINARIES: [&str; 2] = ["sluiced", "sluicectl"];

/// A version as used in tags: digits and dots, with an optional
/// `-prerelease`. Checked strictly because it goes into URLs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub text: String,
    core: [u64; 3],
    pre: Option<String>,
}

impl Version {
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.strip_prefix('v').unwrap_or(s);
        if s.len() > 64 {
            return None;
        }
        let (core, pre) = match s.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (s, None),
        };
        if let Some(p) = pre
            && (p.is_empty() || !p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.'))
        {
            return None;
        }
        let parts: Vec<u64> = core
            .split('.')
            .map(|p| if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) { p.parse().ok() } else { None })
            .collect::<Option<_>>()?;
        let core: [u64; 3] = parts.try_into().ok()?;
        Some(Self { text: s.to_owned(), core, pre: pre.map(str::to_owned) })
    }

    /// Orders by the numbers; a prerelease sorts before its release.
    fn key(&self) -> ([u64; 3], bool) {
        (self.core, self.pre.is_none())
    }

    pub fn is_older_than(&self, other: &Self) -> bool {
        self.key() < other.key()
    }
}

pub fn tarball_name(version: &Version) -> String {
    format!("sluice-{}-linux-{}.tar.gz", version.text, std::env::consts::ARCH)
}

/// Verifies the minisign signature over `SHA256SUMS`.
pub fn verify_sums(pubkey: &str, sums: &[u8], sig: &str) -> Result<()> {
    let pk = minisign_verify::PublicKey::from_base64(pubkey.trim())
        .or_else(|_| minisign_verify::PublicKey::decode(pubkey))
        .map_err(|e| Error::new(format!("the built-in update key is unusable: {e}")))?;
    let sig = minisign_verify::Signature::decode(sig).map_err(|e| Error::new(format!("SHA256SUMS.minisig is malformed: {e}")))?;
    pk.verify(sums, &sig, false)
        .map_err(|_| Error::new("SHA256SUMS signature check failed; refusing to update"))
}

/// The hash `SHA256SUMS` lists for `name`.
pub fn expected_hash(sums: &str, name: &str) -> Result<[u8; 32]> {
    for line in sums.lines() {
        let Some((hash, file)) = line.split_once(char::is_whitespace) else { continue };
        let file = file.trim_start();
        let file = file.strip_prefix('*').unwrap_or(file);
        if file == name {
            let bytes: Vec<u8> = (0..hash.len())
                .step_by(2)
                .map(|i| hash.get(i..i + 2).and_then(|h| u8::from_str_radix(h, 16).ok()))
                .collect::<Option<_>>()
                .ok_or_else(|| Error::new(format!("SHA256SUMS has a malformed hash for {name}")))?;
            return bytes.try_into().map_err(|_| Error::new(format!("SHA256SUMS has a malformed hash for {name}")));
        }
    }
    Err(Error::new(format!("SHA256SUMS doesn't list {name}")))
}

pub fn check_hash(data: &[u8], expected: &[u8; 32]) -> Result<()> {
    if Sha256::digest(data).as_slice() == expected {
        Ok(())
    } else {
        Err(Error::new("the tarball doesn't match SHA256SUMS; refusing to update"))
    }
}

/// Extracts exactly `sluiced` and `sluicectl` from the tarball. Anything
/// else in it (other files, directories, links, paths with `..`) is an
/// error.
pub fn extract(tarball: &[u8]) -> Result<Vec<(&'static str, Vec<u8>)>> {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(tarball));
    let mut out: Vec<(&'static str, Vec<u8>)> = Vec::new();
    for entry in archive.entries().ctx("reading the tarball")? {
        let mut entry = entry.ctx("reading the tarball")?;
        let path = entry.path().ctx("reading the tarball")?.into_owned();
        let mut comps = path.components().filter(|c| !matches!(c, std::path::Component::CurDir));
        let name = match (comps.next(), comps.next()) {
            (Some(std::path::Component::Normal(n)), None) => n.to_str().and_then(|n| BINARIES.iter().find(|b| **b == n)).copied(),
            (None, None) if entry.header().entry_type().is_dir() => continue, // "./"
            _ => None,
        };
        let Some(name) = name else {
            return Err(Error::new(format!("unexpected entry {:?} in the tarball; refusing to update", path)));
        };
        if !entry.header().entry_type().is_file() {
            return Err(Error::new(format!("{name} in the tarball is not a regular file; refusing to update")));
        }
        if out.iter().any(|(n, _)| *n == name) {
            return Err(Error::new(format!("{name} appears twice in the tarball; refusing to update")));
        }
        let mut data = Vec::new();
        (&mut entry).take(MAX_BINARY + 1).read_to_end(&mut data).ctx("reading the tarball")?;
        if data.len() as u64 > MAX_BINARY {
            return Err(Error::new(format!("{name} in the tarball is too large")));
        }
        out.push((name, data));
    }
    for b in BINARIES {
        if !out.iter().any(|(n, _)| *n == b) {
            return Err(Error::new(format!("the tarball has no {b}; refusing to update")));
        }
    }
    Ok(out)
}

fn agent(redirects: u32) -> ureq::Agent {
    ureq::Agent::config_builder()
        .user_agent(concat!("sluicectl/", env!("CARGO_PKG_VERSION")))
        .timeout_global(Some(Duration::from_secs(600)))
        .timeout_connect(Some(Duration::from_secs(30)))
        .max_redirects(redirects)
        .http_status_as_error(false)
        .build()
        .into()
}

fn fetch(url: &str, limit: u64) -> Result<Vec<u8>> {
    let mut resp = agent(10).get(url).call().ctx(format!("fetching {url}"))?;
    if !resp.status().is_success() {
        return Err(Error::new(format!("fetching {url}: HTTP {}", resp.status())));
    }
    resp.body_mut().with_config().limit(limit).read_to_vec().ctx(format!("fetching {url}"))
}

/// The newest release, from where `/releases/latest` redirects to.
fn latest(repo: &str) -> Result<Version> {
    let url = format!("https://github.com/{repo}/releases/latest");
    let resp = agent(0).get(&url).call().ctx(format!("fetching {url}"))?;
    let location = resp
        .headers()
        .get("location")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| Error::new(format!("{url} didn't redirect to a release (HTTP {})", resp.status())))?;
    location
        .rsplit_once("/releases/tag/")
        .and_then(|(_, tag)| Version::parse(tag))
        .ok_or_else(|| Error::new(format!("can't read a version from {location}")))
}

pub struct Options {
    pub to: Option<String>,
    pub allow_downgrade: bool,
}

/// Downloads, verifies and places the new binaries, then replaces this
/// process with the new `sluicectl install`, which rewrites the system files
/// and restarts the services. Returns only on failure.
pub fn update(opts: &Options) -> Result<()> {
    let (Some(repo), Some(pubkey)) = (RELEASE_REPO, UPDATE_PUBKEY) else {
        return Err(Error::new(
            "this build of sluicectl has no release repository or update key, so it can't update itself",
        ));
    };
    let current = Version::parse(env!("CARGO_PKG_VERSION")).expect("own version parses");
    let target = match &opts.to {
        Some(v) => Version::parse(v).ok_or_else(|| Error::new(format!("{v:?} is not a version")))?,
        None => latest(repo)?,
    };
    if target.is_older_than(&current) && !opts.allow_downgrade {
        return Err(Error::new(format!(
            "{} is older than the installed {}; pass --allow-downgrade to install it anyway",
            target.text, current.text
        )));
    }
    if opts.to.is_none() && target == current {
        eprintln!("sluice {} is already the latest version", current.text);
        return Ok(());
    }

    let base = format!("https://github.com/{repo}/releases/download/v{}", target.text);
    let sums = fetch(&format!("{base}/SHA256SUMS"), MAX_SUMS)?;
    let sig = fetch(&format!("{base}/SHA256SUMS.minisig"), MAX_SUMS)?;
    verify_sums(pubkey, &sums, &String::from_utf8_lossy(&sig))?;
    let sums = String::from_utf8(sums).map_err(|_| Error::new("SHA256SUMS is not text"))?;
    let name = tarball_name(&target);
    let hash = expected_hash(&sums, &name)?;
    let tarball = fetch(&format!("{base}/{name}"), MAX_TARBALL)?;
    check_hash(&tarball, &hash)?;
    let files = extract(&tarball)?;

    // sluiced first, so the new sluicectl never runs next to an old daemon
    // binary. Each rename is atomic.
    for (n, data) in files.iter().filter(|(n, _)| *n == "sluiced").chain(files.iter().filter(|(n, _)| *n == "sluicectl")) {
        atomic_write(&Path::new(BIN_DIR).join(n), data, 0o755)?;
    }
    eprintln!("installed sluice {}; rewriting system files and restarting services", target.text);
    let err = std::process::Command::new(SLUICECTL_BIN).arg("install").exec();
    Err(Error::new(format!("running {SLUICECTL_BIN} install: {err}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        let v = |s| Version::parse(s).unwrap();
        assert_eq!(v("v1.2.3").text, "1.2.3");
        assert!(v("0.1.0").is_older_than(&v("0.2.0")));
        assert!(v("0.9.9").is_older_than(&v("0.10.0")));
        assert!(v("1.0.0-rc.1").is_older_than(&v("1.0.0")));
        assert!(!v("1.0.0").is_older_than(&v("1.0.0")));
        for bad in ["1.2", "1.2.3.4", "1.2.x", "1.2.3/../../x", "1.2.3-", "", "1.2.3-a b", "1..3"] {
            assert!(Version::parse(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn sums_lookup() {
        let h = "ab".repeat(32);
        let sums = format!("{h}  sluice-1.0.0-linux-x86_64.tar.gz\n{}  other\n", "00".repeat(32));
        assert_eq!(expected_hash(&sums, "sluice-1.0.0-linux-x86_64.tar.gz").unwrap(), [0xab; 32]);
        assert!(expected_hash(&sums, "missing").is_err());
        assert!(expected_hash("zz  x\n", "x").is_err());
        let star = format!("{h} *x\n");
        assert_eq!(expected_hash(&star, "x").unwrap(), [0xab; 32]);
        let data = b"hello";
        let good: [u8; 32] = Sha256::digest(data).into();
        assert!(check_hash(data, &good).is_ok());
        assert!(check_hash(b"hellO", &good).is_err());
    }

    fn tarball(entries: &[(&str, tar::EntryType, &[u8])]) -> Vec<u8> {
        let mut b = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast()));
        for (path, kind, data) in entries {
            let mut h = tar::Header::new_gnu();
            h.set_entry_type(*kind);
            h.set_size(data.len() as u64);
            h.set_mode(0o755);
            // Write the name raw so `..` can be tested.
            h.as_gnu_mut().unwrap().name[..path.len()].copy_from_slice(path.as_bytes());
            h.set_cksum();
            b.append(&h, *data).unwrap();
        }
        b.into_inner().unwrap().finish().unwrap()
    }

    #[test]
    fn extract_accepts_exactly_the_two_binaries() {
        use tar::EntryType::Regular;
        let ok = tarball(&[("sluiced", Regular, b"d"), ("./sluicectl", Regular, b"c")]);
        let files = extract(&ok).unwrap();
        assert_eq!(files, vec![("sluiced", b"d".to_vec()), ("sluicectl", b"c".to_vec())]);

        let cases: &[&[(&str, tar::EntryType, &[u8])]] = &[
            &[("sluiced", Regular, b"d")],
            &[("sluiced", Regular, b"d"), ("sluicectl", Regular, b"c"), ("extra", Regular, b"x")],
            &[("sluiced", Regular, b"d"), ("../sluicectl", Regular, b"c")],
            &[("sluiced", Regular, b"d"), ("bin/sluicectl", Regular, b"c")],
            &[("sluiced", Regular, b"d"), ("sluicectl", tar::EntryType::Symlink, b"")],
            &[("sluiced", Regular, b"d"), ("sluiced", Regular, b"d"), ("sluicectl", Regular, b"c")],
        ];
        for entries in cases {
            assert!(extract(&tarball(entries)).is_err(), "{:?}", entries.iter().map(|e| e.0).collect::<Vec<_>>());
        }
    }

    #[test]
    fn minisign_signature_check() {
        // Test vectors from the minisign-verify crate's own tests.
        let pk = "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3";
        let prehashed = "untrusted comment: signature from minisign secret key\n\
                         RUQf6LRCGA9i559r3g7V1qNyJDApGip8MfqcadIgT9CuhV3EMhHoN1mGTkUidF/z7SrlQgXdy8ofjb7bNJJylDOocrCo8KLzZwo=\n\
                         trusted comment: timestamp:1556193335\tfile:test\n\
                         y/rUw2y8/hOUYjZU71eHp/Wo1KZ40fGy2VJEDl34XMJM+TX48Ss/17u3IvIfbVR1FkZZSNCisQbuQY+bHwhEBg==";
        assert!(verify_sums(pk, b"test", prehashed).is_ok());
        assert!(verify_sums(pk, b"tesT", prehashed).is_err());
        // The full public key file works too.
        let pk_file = format!("untrusted comment: minisign public key E7620F1842B4E81F\n{pk}\n");
        assert!(verify_sums(&pk_file, b"test", prehashed).is_ok());
        // Legacy (non-prehashed) signatures are refused.
        let legacy = "untrusted comment: signature from minisign secret key\n\
                      RWQf6LRCGA9i59SLOFxz6NxvASXDJeRtuZykwQepbDEGt87ig1BNpWaVWuNrm73YiIiJbq71Wi+dP9eKL8OC351vwIasSSbXxwA=\n\
                      trusted comment: timestamp:1555779966\tfile:test\n\
                      QtKMXWyYcwdpZAlPF7tE2ENJkRd1ujvKjlj1m9RtHTBnZPa5WKU5uWRs5GoP5M/VqE81QFuMKI5k/SfNQUaOAA==";
        assert!(verify_sums(pk, b"test", legacy).is_err());
    }

    /// Run by the release workflow on the files it's about to publish
    /// (`SLUICE_RELEASE_DIR`), so a release is checked with the same code
    /// and built-in key that `update` uses.
    #[test]
    #[ignore = "needs SLUICE_RELEASE_DIR and a build with the update key"]
    fn release_files_pass_the_update_checks() {
        let dir = std::path::PathBuf::from(std::env::var("SLUICE_RELEASE_DIR").expect("SLUICE_RELEASE_DIR is not set"));
        let pubkey = UPDATE_PUBKEY.expect("built without SLUICE_UPDATE_PUBKEY");
        let sums = std::fs::read(dir.join("SHA256SUMS")).unwrap();
        let sig = std::fs::read_to_string(dir.join("SHA256SUMS.minisig")).unwrap();
        verify_sums(pubkey, &sums, &sig).unwrap();

        let sums = String::from_utf8(sums).unwrap();
        let version = Version::parse(env!("CARGO_PKG_VERSION")).unwrap();
        let name = tarball_name(&version);
        let tarball = std::fs::read(dir.join(&name)).unwrap();
        check_hash(&tarball, &expected_hash(&sums, &name).unwrap()).unwrap();
        let files: Vec<_> = extract(&tarball).unwrap().into_iter().map(|(n, _)| n).collect();
        assert_eq!(files.len(), 2);

        for line in sums.lines() {
            let file = line.split_whitespace().nth(1).unwrap().trim_start_matches('*');
            let data = std::fs::read(dir.join(file)).unwrap();
            check_hash(&data, &expected_hash(&sums, file).unwrap()).unwrap();
        }
    }
}
