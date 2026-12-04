//! `sluicectl netns`: the `sluice` namespace, `wg0` inside it, and the status
//! file. Runs as `sluice-netns.service`.
//!
//! The WireGuard interface is created in the root namespace under
//! [`ROOT_IFACE`], configured there (so its UDP socket, and the endpoint's
//! name lookup, use the real connection), then moved into `sluice` and
//! renamed to `wg0`. Inside, its only route is the default route, so
//! everything the daemon sends goes through the tunnel or nowhere.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Utc};
use sluice_proto::netns::{NetnsStatus, WRITE_INTERVAL_SECS};
use sluice_proto::paths::{NAMESPACE, WG_CONFIG, WG_INTERFACE};

use crate::files::NSSWITCH;
use crate::sys::{Cmd, Context as _, Error, Result, Runner, atomic_write};
use crate::wgconf::{self, WgConfig};

/// The interface's name in the root namespace before it moves. Sluice's own,
/// so cleanup never touches a `wg0` the user has there.
pub const ROOT_IFACE: &str = "sluice-wg0";

const IP: &str = "ip";
const WG: &str = "wg";

/// Reads and validates `/etc/sluice/wg.conf`. `None` when there isn't one.
pub fn load_config(path: &Path) -> Result<Option<WgConfig>> {
    match fs::read_to_string(path) {
        Ok(text) => wgconf::parse(&text).map(Some).map_err(|errs| {
            let list: Vec<String> = errs.iter().map(ToString::to_string).collect();
            Error::new(format!("{} is invalid; set it again from the app:\n{}", path.display(), list.join("\n")))
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).ctx(format!("reading {}", path.display())),
    }
}

/// Removes the namespace and any leftover interface. Best effort; never
/// fails, so it's safe as `ExecStopPost=` and before every `up`.
pub fn down(r: &mut impl Runner) {
    r.try_run(&Cmd::new(IP, &["netns", "delete", NAMESPACE]));
    r.try_run(&Cmd::new(IP, &["link", "delete", ROOT_IFACE]));
}

/// Creates the namespace with `lo`, plus `wg0` when there's a config. On any
/// failure everything is torn down again.
pub fn up(r: &mut impl Runner, cfg: Option<&WgConfig>) -> Result<()> {
    down(r);
    let result = up_inner(r, cfg);
    if result.is_err() {
        down(r);
    }
    result
}

fn up_inner(r: &mut impl Runner, cfg: Option<&WgConfig>) -> Result<()> {
    let ns = |args: &[&str]| {
        let mut v = vec!["-n", NAMESPACE];
        v.extend_from_slice(args);
        Cmd::new(IP, &v)
    };
    r.check(&Cmd::new(IP, &["netns", "add", NAMESPACE]))?;
    r.check(&ns(&["link", "set", "lo", "up"]))?;
    let Some(cfg) = cfg else { return Ok(()) };

    r.check(&Cmd::new(IP, &["link", "add", ROOT_IFACE, "type", "wireguard"]))?;
    // The private key goes over stdin, never argv.
    r.check(&Cmd::new(WG, &["setconf", ROOT_IFACE, "/dev/stdin"]).stdin(cfg.to_setconf()))?;
    r.check(&Cmd::new(IP, &["link", "set", ROOT_IFACE, "netns", NAMESPACE]))?;
    r.check(&ns(&["link", "set", ROOT_IFACE, "name", WG_INTERFACE]))?;
    for addr in &cfg.addresses {
        r.check(&ns(&["address", "add", &addr.to_string(), "dev", WG_INTERFACE]))?;
    }
    r.check(&ns(&["link", "set", WG_INTERFACE, "mtu", &cfg.mtu_or_default().to_string()]))?;
    r.check(&ns(&["link", "set", WG_INTERFACE, "up"]))?;
    if cfg.has_ipv4() {
        r.check(&ns(&["-4", "route", "add", "default", "dev", WG_INTERFACE]))?;
    }
    if cfg.has_ipv6() {
        r.check(&ns(&["-6", "route", "add", "default", "dev", WG_INTERFACE]))?;
    }
    Ok(())
}

/// Builds the status from `wg show` inside the namespace. A failing `wg`
/// just leaves the handshake unknown; the daemon's self-check judges the
/// namespace itself.
pub fn status(r: &mut impl Runner, cfg: Option<&WgConfig>, now: DateTime<Utc>) -> NetnsStatus {
    let Some(cfg) = cfg else {
        return NetnsStatus { written_at: now, configured: false, server: None, last_handshake_at: None, dns: vec![] };
    };
    let wg_show = |what: &str| Cmd::new(IP, &["netns", "exec", NAMESPACE, WG, "show", WG_INTERFACE, what]);
    let handshake = r
        .run(&wg_show("latest-handshakes"))
        .ok()
        .filter(|o| o.success)
        .and_then(|o| {
            o.stdout
                .lines()
                .filter_map(|l| l.split('\t').nth(1)?.trim().parse::<i64>().ok())
                .filter(|&t| t > 0)
                .max()
        })
        .and_then(|t| DateTime::from_timestamp(t, 0));
    // The endpoint as WireGuard currently uses it (resolved, and updated if
    // the server roams); the configured one as a fallback.
    let endpoint = r
        .run(&wg_show("endpoints"))
        .ok()
        .filter(|o| o.success)
        .and_then(|o| {
            o.stdout
                .lines()
                .filter_map(|l| l.split('\t').nth(1).map(str::trim))
                .find(|e| !e.is_empty() && *e != "(none)")
                .map(str::to_owned)
        })
        .or_else(|| cfg.peers.first().map(|p| p.endpoint.as_str().to_owned()));
    NetnsStatus {
        written_at: now,
        configured: true,
        server: endpoint,
        last_handshake_at: handshake,
        dns: cfg.dns.clone(),
    }
}

/// `resolv.conf` for the daemon: the in-tunnel DNS servers, or none at all
/// when unconfigured.
pub fn resolv_conf(cfg: Option<&WgConfig>) -> String {
    let mut s = String::from("# Written by sluicectl netns; bound over /etc/resolv.conf for sluiced.\n");
    match cfg {
        Some(cfg) => {
            for d in &cfg.dns {
                s.push_str(&format!("nameserver {d}\n"));
            }
        }
        None => s.push_str("# No WireGuard config: no name servers.\n"),
    }
    s
}

pub fn write_status(dir: &Path, status: &NetnsStatus) -> Result<()> {
    let json = serde_json::to_vec_pretty(status).ctx("encoding status")?;
    atomic_write(&dir.join("status.json"), &json, 0o640)
}

/// Tells systemd the service is ready (`Type=notify`). Does nothing outside
/// systemd.
fn notify_ready() -> Result<()> {
    use std::os::linux::net::SocketAddrExt as _;
    use std::os::unix::net::{SocketAddr, UnixDatagram};

    let Some(target) = std::env::var_os("NOTIFY_SOCKET") else { return Ok(()) };
    let target = target.to_string_lossy().into_owned();
    let addr = match target.strip_prefix('@') {
        Some(name) => SocketAddr::from_abstract_name(name.as_bytes()),
        None => SocketAddr::from_pathname(&target),
    }
    .ctx("NOTIFY_SOCKET")?;
    let sock = UnixDatagram::unbound().ctx("notify socket")?;
    sock.send_to_addr(b"READY=1", &addr).ctx("notifying systemd")?;
    Ok(())
}

fn runtime_dir() -> PathBuf {
    std::env::var_os("RUNTIME_DIRECTORY")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(sluice_proto::paths::NETNS_STATUS).parent().expect("has parent").to_owned())
}

/// The service: set everything up, report ready, then refresh the status
/// file until systemd stops us. Teardown is `netns --down`, run by
/// `ExecStopPost=` so it happens even if this process dies.
pub fn run_service(r: &mut impl Runner) -> Result<()> {
    let cfg = load_config(Path::new(WG_CONFIG))?;
    up(r, cfg.as_ref())?;
    let dir = runtime_dir();
    fs::create_dir_all(&dir).ctx(format!("creating {}", dir.display()))?;
    atomic_write(&dir.join("resolv.conf"), resolv_conf(cfg.as_ref()).as_bytes(), 0o644)?;
    atomic_write(&dir.join("nsswitch.conf"), NSSWITCH.as_bytes(), 0o644)?;
    write_status(&dir, &status(r, cfg.as_ref(), Utc::now()))?;
    notify_ready()?;
    eprintln!(
        "namespace {NAMESPACE} is up ({})",
        if cfg.is_some() { "with wg0" } else { "unconfigured: lo only" }
    );
    loop {
        std::thread::sleep(Duration::from_secs(WRITE_INTERVAL_SECS));
        if let Err(e) = write_status(&dir, &status(r, cfg.as_ref(), Utc::now())) {
            eprintln!("{e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys::fake::Fake;

    const PRIV: &str = "yAnz5TF+lXXJte14tji3zlMNq+hd2rYUIgJBgB3fBmk=";
    const PUB: &str = "xTIBA5rboUvnH4htodjb6e697QjLERt1NAB4mZqp8Dg=";

    fn cfg() -> WgConfig {
        wgconf::parse(&format!(
            "[Interface]\nPrivateKey = {PRIV}\nAddress = 10.2.0.2/32, 2a07:b944::2:2/128\n\
             [Peer]\nPublicKey = {PUB}\nAllowedIPs = 0.0.0.0/0, ::/0\nEndpoint = 203.0.113.7:51820\n"
        ))
        .unwrap()
    }

    #[test]
    fn up_unconfigured_is_lo_only() {
        let mut f = Fake::default();
        up(&mut f, None).unwrap();
        assert_eq!(
            f.lines(),
            [
                "ip netns delete sluice",
                "ip link delete sluice-wg0",
                "ip netns add sluice",
                "ip -n sluice link set lo up",
            ]
        );
    }

    #[test]
    fn up_with_config() {
        let mut f = Fake::default();
        up(&mut f, Some(&cfg())).unwrap();
        assert_eq!(
            f.lines()[2..],
            [
                "ip netns add sluice",
                "ip -n sluice link set lo up",
                "ip link add sluice-wg0 type wireguard",
                "wg setconf sluice-wg0 /dev/stdin <stdin>",
                "ip link set sluice-wg0 netns sluice",
                "ip -n sluice link set sluice-wg0 name wg0",
                "ip -n sluice address add 10.2.0.2/32 dev wg0",
                "ip -n sluice address add 2a07:b944::2:2/128 dev wg0",
                "ip -n sluice link set wg0 mtu 1420",
                "ip -n sluice link set wg0 up",
                "ip -n sluice -4 route add default dev wg0",
                "ip -n sluice -6 route add default dev wg0",
            ]
        );
        // The key went over stdin, only wg keys, and never into argv.
        let setconf = &f.ran[5];
        let stdin = String::from_utf8(setconf.stdin.clone().unwrap()).unwrap();
        assert!(stdin.contains(PRIV) && !stdin.contains("Address"));
        assert!(f.ran.iter().all(|c| c.args.iter().all(|a| !a.contains(PRIV))));
    }

    #[test]
    fn ipv4_only_config_gets_no_ipv6_route() {
        let mut c = cfg();
        c.addresses.retain(|a| a.addr.is_ipv4());
        let mut f = Fake::default();
        up(&mut f, Some(&c)).unwrap();
        assert!(!f.lines().iter().any(|l| l.contains("-6 route")));
    }

    #[test]
    fn failure_tears_down() {
        let mut f = Fake::default();
        f.answer("wg setconf", false, "");
        let e = up(&mut f, Some(&cfg())).unwrap_err();
        assert!(e.message.contains("wg setconf"), "{e}");
        let lines = f.lines();
        assert_eq!(lines[lines.len() - 2..], ["ip netns delete sluice", "ip link delete sluice-wg0"]);
    }

    #[test]
    fn status_from_wg_show() {
        let mut f = Fake::default();
        f.answer("ip netns exec sluice wg show wg0 latest-handshakes", true, &format!("{PUB}\t1764900000\n"));
        f.answer("ip netns exec sluice wg show wg0 endpoints", true, &format!("{PUB}\t198.51.100.9:51820\n"));
        let now = Utc::now();
        let s = status(&mut f, Some(&cfg()), now);
        assert!(s.configured);
        assert_eq!(s.server.as_deref(), Some("198.51.100.9:51820"));
        assert_eq!(s.last_handshake_at.unwrap().timestamp(), 1_764_900_000);
        assert_eq!(s.dns, vec!["10.2.0.1".parse::<std::net::IpAddr>().unwrap()]);
        assert_eq!(s.written_at, now);
    }

    #[test]
    fn status_without_handshake_or_wg() {
        let mut f = Fake::default();
        f.answer("ip netns exec sluice wg show wg0 latest-handshakes", true, &format!("{PUB}\t0\n"));
        f.answer("ip netns exec sluice wg show wg0 endpoints", false, "");
        let s = status(&mut f, Some(&cfg()), Utc::now());
        assert_eq!(s.last_handshake_at, None);
        assert_eq!(s.server.as_deref(), Some("203.0.113.7:51820"));

        let s = status(&mut Fake::default(), None, Utc::now());
        assert!(!s.configured && s.dns.is_empty() && s.server.is_none());
    }

    #[test]
    fn resolv_conf_lists_tunnel_dns_only() {
        assert_eq!(
            resolv_conf(Some(&cfg())).lines().filter(|l| !l.starts_with('#')).collect::<Vec<_>>(),
            ["nameserver 10.2.0.1"]
        );
        assert!(!resolv_conf(None).contains("nameserver"));
    }

    #[test]
    fn load_config_missing_and_invalid() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("wg.conf");
        assert!(load_config(&p).unwrap().is_none());
        fs::write(&p, format!("[Interface]\nPrivateKey = {PRIV}\nPostUp = x\n")).unwrap();
        let e = load_config(&p).unwrap_err();
        assert!(e.message.contains("`PostUp`") && !e.message.contains(PRIV), "{e}");
    }
}
