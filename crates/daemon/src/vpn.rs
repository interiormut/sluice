//! VPN status: a self-check of the daemon's own namespace over netlink, the
//! handshake from the netns status file, and the exit IP.

use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use futures_util::TryStreamExt as _;
use rtnetlink::packet_route::link::{InfoKind, LinkAttribute, LinkInfo};
use rtnetlink::packet_route::route::{RouteAddress, RouteAttribute, RouteType};
use rtnetlink::{RouteMessageBuilder, new_connection};
use sluice_proto::netns::{NetnsStatus, STALE_AFTER_SECS};
use sluice_proto::paths::WG_INTERFACE;
use sluice_proto::vpn::HANDSHAKE_FRESH_SECS;
use sluice_proto::{Event, Vpn, VpnState};
use tokio::sync::{Notify, broadcast, watch};

use crate::net::Net;

const POLL: Duration = Duration::from_secs(10);
const SELF_CHECK_EVERY: Duration = Duration::from_secs(60);
const EXIT_IP_EVERY: Duration = Duration::from_secs(600);
const RT_TABLE_LOCAL: u32 = 255;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub index: u32,
    pub name: String,
    pub kind: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    pub table: u32,
    pub kind: RouteKind,
    pub oif: Option<u32>,
    pub destination: Option<IpAddr>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteKind {
    Unicast,
    /// Local, broadcast, anycast, multicast: delivery to this host.
    Local,
    /// Blackhole, unreachable, prohibit: drops traffic.
    Drop,
    Other,
}

/// What the self-check found: whether `wg0` exists, and what's wrong.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CheckResult {
    pub has_wg0: bool,
    pub problems: Vec<String>,
}

/// Passes only when the interfaces are `lo` and at most `wg0` (a WireGuard
/// interface), and every route leaves through `wg0`. Routes on `lo` are
/// fine for loopback addresses and for the kernel's local table.
pub fn self_check(links: &[Link], routes: &[Route]) -> CheckResult {
    let mut r = CheckResult::default();
    let name_of = |idx: u32| links.iter().find(|l| l.index == idx).map(|l| l.name.as_str());
    let mut has_lo = false;
    for l in links {
        match l.name.as_str() {
            "lo" => has_lo = true,
            n if n == WG_INTERFACE => {
                r.has_wg0 = true;
                if l.kind.as_deref() != Some("wireguard") {
                    r.problems.push(format!("{WG_INTERFACE} is not a WireGuard interface"));
                }
            }
            other => r.problems.push(format!("unexpected interface {other}")),
        }
    }
    if !has_lo {
        r.problems.push("the loopback interface is missing".into());
    }
    for route in routes {
        let via = route.oif.and_then(name_of);
        let ok = match (route.kind, via) {
            (RouteKind::Drop, _) => true,
            (RouteKind::Local, Some("lo")) => true,
            (RouteKind::Local, Some(n)) if n == WG_INTERFACE => route.table == RT_TABLE_LOCAL,
            (RouteKind::Unicast, Some(n)) if n == WG_INTERFACE => true,
            (RouteKind::Unicast, Some("lo")) => route.destination.is_some_and(|d| d.is_loopback()),
            _ => false,
        };
        if !ok {
            let dest = route.destination.map_or_else(|| "default".to_owned(), |d| d.to_string());
            r.problems.push(format!("route to {dest} doesn't go through {WG_INTERFACE} (via {})", via.unwrap_or("nothing")));
        }
    }
    r
}

/// The VPN state from the self-check and the status file.
pub fn compute(check: &CheckResult, status: Option<&NetnsStatus>, now: DateTime<Utc>) -> (VpnState, Vec<String>) {
    if !check.problems.is_empty() {
        return (VpnState::Unsafe, check.problems.clone());
    }
    let fresh_status = status.filter(|s| (now - s.written_at).num_seconds() <= STALE_AFTER_SECS);
    match (check.has_wg0, fresh_status) {
        (false, Some(s)) if s.configured => {
            (VpnState::Unsafe, vec![format!("a WireGuard config is set but {WG_INTERFACE} is missing")])
        }
        (false, _) => (VpnState::Unconfigured, vec![]),
        (true, Some(s)) => {
            let fresh = s.last_handshake_at.is_some_and(|t| (now - t).num_seconds() < HANDSHAKE_FRESH_SECS);
            (if fresh { VpnState::Up } else { VpnState::Down }, vec![])
        }
        // wg0 exists but the status file is missing or stale: unknown, so
        // don't claim it's up.
        (true, None) => (VpnState::Down, vec![]),
    }
}

async fn read_namespace() -> Result<(Vec<Link>, Vec<Route>), String> {
    let (conn, handle, _) = new_connection().map_err(|e| format!("netlink: {e}"))?;
    let task = tokio::spawn(conn);
    let result = async {
        let mut links = Vec::new();
        let mut stream = handle.link().get().execute();
        while let Some(msg) = stream.try_next().await.map_err(|e| format!("netlink links: {e}"))? {
            let mut link = Link { index: msg.header.index, name: String::new(), kind: None };
            for attr in msg.attributes {
                match attr {
                    LinkAttribute::IfName(n) => link.name = n,
                    LinkAttribute::LinkInfo(infos) => {
                        for info in infos {
                            if let LinkInfo::Kind(k) = info {
                                link.kind = Some(match k {
                                    InfoKind::Wireguard => "wireguard".to_owned(),
                                    other => format!("{other:?}").to_lowercase(),
                                });
                            }
                        }
                    }
                    _ => {}
                }
            }
            links.push(link);
        }
        let mut routes = Vec::new();
        for msg in [RouteMessageBuilder::<std::net::Ipv4Addr>::new().build(), RouteMessageBuilder::<std::net::Ipv6Addr>::new().build()] {
            let mut stream = handle.route().get(msg).execute();
            while let Some(m) = stream.try_next().await.map_err(|e| format!("netlink routes: {e}"))? {
                let mut route = Route {
                    table: u32::from(m.header.table),
                    kind: match m.header.kind {
                        RouteType::Unicast => RouteKind::Unicast,
                        RouteType::Local | RouteType::Broadcast | RouteType::Anycast | RouteType::Multicast => RouteKind::Local,
                        RouteType::BlackHole | RouteType::Unreachable | RouteType::Prohibit => RouteKind::Drop,
                        _ => RouteKind::Other,
                    },
                    oif: None,
                    destination: None,
                };
                for attr in m.attributes {
                    match attr {
                        RouteAttribute::Table(t) => route.table = t,
                        RouteAttribute::Oif(i) => route.oif = Some(i),
                        RouteAttribute::Destination(RouteAddress::Inet(a)) => route.destination = Some(a.into()),
                        RouteAttribute::Destination(RouteAddress::Inet6(a)) => route.destination = Some(a.into()),
                        _ => {}
                    }
                }
                routes.push(route);
            }
        }
        Ok((links, routes))
    }
    .await;
    task.abort();
    result
}

async fn read_status(path: &PathBuf) -> Option<NetnsStatus> {
    let bytes = tokio::fs::read(path).await.ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub struct Monitor {
    pub status_path: PathBuf,
    pub exit_ip_url: String,
    pub net: Arc<Net>,
    pub tx: watch::Sender<Vpn>,
    pub events: broadcast::Sender<Event>,
    pub check_now: Arc<Notify>,
    /// Fired once the first check has published a real state.
    pub ready: Option<tokio::sync::oneshot::Sender<()>>,
}

pub fn initial() -> Vpn {
    Vpn {
        state: VpnState::Unsafe,
        server: None,
        last_handshake_at: None,
        exit_ip: None,
        exit_ip_checked_at: None,
        problems: vec!["the self-check hasn't run yet".into()],
    }
}

impl Monitor {
    pub async fn run(mut self) {
        let mut last_check: Option<(Instant, CheckResult)> = None;
        let mut last_exit_check: Option<Instant> = None;
        let mut force = true;
        loop {
            let status = read_status(&self.status_path).await;
            // DNS servers follow the status file.
            let dns: Vec<IpAddr> = status.as_ref().map(|s| s.dns.clone()).unwrap_or_default();
            self.net.resolver.set_servers(&dns);

            let due = force || last_check.as_ref().is_none_or(|(t, _)| t.elapsed() >= SELF_CHECK_EVERY);
            if due {
                let result = match read_namespace().await {
                    Ok((links, routes)) => self_check(&links, &routes),
                    Err(e) => CheckResult { has_wg0: false, problems: vec![format!("can't read the namespace: {e}")] },
                };
                last_check = Some((Instant::now(), result));
            }
            let check = &last_check.as_ref().expect("set above").1;
            let (state, problems) = compute(check, status.as_ref(), Utc::now());
            let was_up = self.tx.borrow().state == VpnState::Up;
            self.publish(|v| {
                v.state = state;
                v.problems = problems;
                v.server = status.as_ref().and_then(|s| s.server.clone());
                v.last_handshake_at = status.as_ref().and_then(|s| s.last_handshake_at);
            });
            if let Some(ready) = self.ready.take() {
                let _ = ready.send(());
            }
            if state == VpnState::Up && (!was_up || last_exit_check.is_none_or(|t| t.elapsed() >= EXIT_IP_EVERY)) {
                last_exit_check = Some(Instant::now());
                self.check_exit_ip().await;
            }
            force = false;
            tokio::select! {
                () = tokio::time::sleep(POLL) => {}
                () = self.check_now.notified() => force = true,
            }
        }
    }

    /// Updates the shared value and sends a `vpn` event if anything changed.
    fn publish(&self, f: impl FnOnce(&mut Vpn)) {
        let changed = self.tx.send_if_modified(|v| {
            let before = v.clone();
            f(v);
            *v != before
        });
        if changed {
            let _ = self.events.send(Event::Vpn(self.tx.borrow().clone()));
        }
    }

    async fn check_exit_ip(&self) {
        let result = async {
            let resp = self.net.client.get(&self.exit_ip_url).send().await.map_err(|e| e.to_string())?;
            if !resp.status().is_success() {
                return Err(format!("HTTP {}", resp.status()));
            }
            let body = resp.text().await.map_err(|e| e.to_string())?;
            body.trim().parse::<IpAddr>().map_err(|_| "the exit-IP service didn't return an address".to_owned())
        }
        .await;
        match result {
            Ok(ip) => self.publish(|v| {
                v.exit_ip = Some(ip.to_string());
                v.exit_ip_checked_at = Some(Utc::now());
            }),
            Err(e) => eprintln!("exit-IP check: {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn links(wg: bool) -> Vec<Link> {
        let mut v = vec![Link { index: 1, name: "lo".into(), kind: None }];
        if wg {
            v.push(Link { index: 2, name: "wg0".into(), kind: Some("wireguard".into()) });
        }
        v
    }

    fn route(table: u32, kind: RouteKind, oif: u32, dst: Option<&str>) -> Route {
        Route { table, kind, oif: Some(oif), destination: dst.map(|d| d.parse().unwrap()) }
    }

    /// What `ip route show table all` looks like inside a healthy namespace.
    fn healthy_routes() -> Vec<Route> {
        vec![
            route(254, RouteKind::Unicast, 2, None),
            route(255, RouteKind::Local, 1, Some("127.0.0.0")),
            route(255, RouteKind::Local, 1, Some("127.0.0.1")),
            route(255, RouteKind::Local, 1, Some("127.255.255.255")),
            route(255, RouteKind::Local, 2, Some("10.2.0.2")),
            route(254, RouteKind::Unicast, 1, Some("::1")),
            route(254, RouteKind::Unicast, 2, None),
            route(255, RouteKind::Local, 1, Some("::1")),
            route(255, RouteKind::Local, 2, Some("2a07:b944::2:2")),
            route(255, RouteKind::Local, 2, Some("ff00::")),
        ]
    }

    #[test]
    fn healthy_namespace_passes() {
        let r = self_check(&links(true), &healthy_routes());
        assert_eq!(r, CheckResult { has_wg0: true, problems: vec![] });
        let r = self_check(&links(false), &[route(255, RouteKind::Local, 1, Some("127.0.0.1"))]);
        assert_eq!(r, CheckResult { has_wg0: false, problems: vec![] });
    }

    #[test]
    fn extra_interface_or_route_fails() {
        let mut l = links(true);
        l.push(Link { index: 3, name: "eth0".into(), kind: None });
        let mut routes = healthy_routes();
        routes.push(route(254, RouteKind::Unicast, 3, Some("192.168.1.0")));
        let r = self_check(&l, &routes);
        assert_eq!(r.problems.len(), 2, "{:?}", r.problems);
        // A default route on lo is not allowed.
        let r = self_check(&links(true), &[route(254, RouteKind::Unicast, 1, None)]);
        assert_eq!(r.problems.len(), 1);
        // wg0 that isn't WireGuard.
        let mut l = links(true);
        l[1].kind = Some("dummy".into());
        assert_eq!(self_check(&l, &[]).problems.len(), 1);
        // Blackhole routes are fine anywhere.
        let r = self_check(&links(true), &[Route { table: 254, kind: RouteKind::Drop, oif: None, destination: None }]);
        assert!(r.problems.is_empty());
    }

    fn status(configured: bool, handshake_ago: Option<i64>, written_ago: i64) -> NetnsStatus {
        let now = Utc::now();
        NetnsStatus {
            written_at: now - chrono::Duration::seconds(written_ago),
            configured,
            server: Some("1.2.3.4:51820".into()),
            last_handshake_at: handshake_ago.map(|s| now - chrono::Duration::seconds(s)),
            dns: vec![],
        }
    }

    #[test]
    fn states() {
        let now = Utc::now();
        let ok_wg = CheckResult { has_wg0: true, problems: vec![] };
        let ok_lo = CheckResult { has_wg0: false, problems: vec![] };
        assert_eq!(compute(&ok_wg, Some(&status(true, Some(30), 1)), now).0, VpnState::Up);
        assert_eq!(compute(&ok_wg, Some(&status(true, Some(200), 1)), now).0, VpnState::Down);
        assert_eq!(compute(&ok_wg, Some(&status(true, None, 1)), now).0, VpnState::Down);
        assert_eq!(compute(&ok_wg, Some(&status(true, Some(30), 120)), now).0, VpnState::Down);
        assert_eq!(compute(&ok_wg, None, now).0, VpnState::Down);
        assert_eq!(compute(&ok_lo, Some(&status(false, None, 1)), now).0, VpnState::Unconfigured);
        assert_eq!(compute(&ok_lo, None, now).0, VpnState::Unconfigured);
        assert_eq!(compute(&ok_lo, Some(&status(true, Some(1), 1)), now).0, VpnState::Unsafe);
        let bad = CheckResult { has_wg0: true, problems: vec!["x".into()] };
        assert_eq!(compute(&bad, Some(&status(true, Some(1), 1)), now), (VpnState::Unsafe, vec!["x".into()]));
    }
}
