//! Strict parser and normalizer for WireGuard `.conf` files (wg-quick
//! format), as `sluicectl set-config` accepts them.
//!
//! Only a fixed set of keys is accepted; anything else, the `PreUp`/`PostUp`
//! hooks above all, is rejected. Error messages name keys and line numbers
//! but never echo values or unknown text, so a private key never ends up in
//! an error.

use std::fmt::{self, Write as _};
use std::net::IpAddr;
use std::str::FromStr;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;

/// DNS server used when the config has no `DNS` line (Proton's in-tunnel
/// resolver).
pub const DEFAULT_DNS: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(10, 2, 0, 1));
/// Added to every peer that has no `PersistentKeepalive`.
pub const DEFAULT_KEEPALIVE: u16 = 25;
/// `wg0`'s MTU when the config has none (wg-quick's usual value).
pub const DEFAULT_MTU: u16 = 1420;

/// A WireGuard key: 32 bytes, base64. Debug never shows it.
#[derive(Clone, PartialEq, Eq)]
pub struct Key(String);

impl Key {
    fn parse(s: &str) -> Option<Self> {
        match B64.decode(s) {
            Ok(bytes) if bytes.len() == 32 => Some(Self(s.to_owned())),
            _ => None,
        }
    }

    pub fn as_base64(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Key(<redacted>)")
    }
}

/// An address with an optional prefix length, e.g. `10.2.0.2/32` or `::/0`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IpNet {
    pub addr: IpAddr,
    pub prefix: Option<u8>,
}

impl FromStr for IpNet {
    type Err = ();
    fn from_str(s: &str) -> Result<Self, ()> {
        let (addr, prefix) = match s.split_once('/') {
            Some((a, p)) => (a, Some(p)),
            None => (s, None),
        };
        let addr: IpAddr = addr.parse().map_err(|_| ())?;
        let max = if addr.is_ipv4() { 32 } else { 128 };
        let prefix = match prefix {
            Some(p) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => {
                let n: u8 = p.parse().map_err(|_| ())?;
                if n > max {
                    return Err(());
                }
                Some(n)
            }
            Some(_) => return Err(()),
            None => None,
        };
        Ok(Self { addr, prefix })
    }
}

impl fmt::Display for IpNet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.prefix {
            Some(p) => write!(f, "{}/{}", self.addr, p),
            None => write!(f, "{}", self.addr),
        }
    }
}

/// `host:port`, where host is an IP (v6 in brackets) or a DNS name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint(String);

impl Endpoint {
    fn parse(s: &str) -> Option<Self> {
        let (host, port) = s.rsplit_once(':')?;
        let port: u16 = port.parse().ok()?;
        if port == 0 {
            return None;
        }
        let ok_host = if let Some(v6) = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
            v6.parse::<std::net::Ipv6Addr>().is_ok()
        } else {
            host.parse::<std::net::Ipv4Addr>().is_ok() || is_hostname(host)
        };
        ok_host.then(|| Self(s.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

fn is_hostname(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 253
        && s.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peer {
    pub public_key: Key,
    pub preshared_key: Option<Key>,
    pub endpoint: Endpoint,
    pub allowed_ips: Vec<IpNet>,
    /// Seconds; `0` means off. Always set after normalizing.
    pub persistent_keepalive: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WgConfig {
    pub private_key: Key,
    pub addresses: Vec<IpNet>,
    /// Never empty: [`DEFAULT_DNS`] when the file has none.
    pub dns: Vec<IpAddr>,
    pub mtu: Option<u16>,
    pub peers: Vec<Peer>,
}

/// One problem with a config. `Display` gives `line N: message`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError {
    pub line: Option<usize>,
    pub message: String,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.line {
            Some(n) => write!(f, "line {n}: {}", self.message),
            None => f.write_str(&self.message),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Interface,
    Peer,
}

/// The canonical spelling of every key we accept, per section.
const INTERFACE_KEYS: &[&str] = &["PrivateKey", "Address", "DNS", "MTU"];
const PEER_KEYS: &[&str] =
    &["PublicKey", "PresharedKey", "Endpoint", "AllowedIPs", "PersistentKeepalive"];

/// Keys that are valid WireGuard but deliberately refused. Named in errors
/// so the user knows why.
const REFUSED_KEYS: &[&str] = &[
    "PreUp", "PostUp", "PreDown", "PostDown", "Table", "SaveConfig", "ListenPort", "FwMark",
];

fn canonical(key: &str, allowed: &[&'static str]) -> Option<&'static str> {
    allowed.iter().copied().find(|k| k.eq_ignore_ascii_case(key))
}

/// Names a key in an error only when it can't be a secret: a known key, or
/// a short purely alphabetic word. Anything else is "an unrecognized key".
fn describe_key(key: &str) -> String {
    let all = INTERFACE_KEYS.iter().chain(PEER_KEYS).chain(REFUSED_KEYS);
    if let Some(k) = all.copied().find(|k| k.eq_ignore_ascii_case(key)) {
        return format!("`{k}`");
    }
    if !key.is_empty() && key.len() <= 24 && key.bytes().all(|b| b.is_ascii_alphabetic()) {
        format!("`{key}`")
    } else {
        "an unrecognized key".to_owned()
    }
}

#[derive(Default)]
struct RawInterface {
    line: usize,
    private_key: Option<Key>,
    addresses: Vec<IpNet>,
    dns: Vec<IpAddr>,
    mtu: Option<u16>,
}

#[derive(Default)]
struct RawPeer {
    line: usize,
    public_key: Option<Key>,
    preshared_key: Option<Key>,
    endpoint: Option<Endpoint>,
    allowed_ips: Vec<IpNet>,
    persistent_keepalive: Option<u16>,
}

fn list<T: FromStr>(value: &str) -> Option<Vec<T>> {
    value.split(',').map(|v| v.trim().parse().ok()).collect()
}

/// Parses and validates a config, collecting every problem. On success the
/// result is normalized: `DNS` defaulted and `PersistentKeepalive` added.
pub fn parse(text: &str) -> Result<WgConfig, Vec<ConfigError>> {
    let mut errors = Vec::new();
    let mut err = |line: usize, message: String| {
        errors.push(ConfigError { line: Some(line), message });
    };

    let mut interfaces: Vec<RawInterface> = Vec::new();
    let mut peers: Vec<RawPeer> = Vec::new();
    let mut section: Option<Section> = None;

    for (i, raw) in text.lines().enumerate() {
        let n = i + 1;
        // wg-quick strips everything after '#'. Base64 never contains '#'.
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            let name = name.trim();
            if name.eq_ignore_ascii_case("Interface") {
                section = Some(Section::Interface);
                interfaces.push(RawInterface { line: n, ..Default::default() });
            } else if name.eq_ignore_ascii_case("Peer") {
                section = Some(Section::Peer);
                peers.push(RawPeer { line: n, ..Default::default() });
            } else {
                section = None;
                err(n, "unknown section; only [Interface] and [Peer] are allowed".into());
            }
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            err(n, "not a `[Section]` or `Key = Value` line".into());
            continue;
        };
        let (key, value) = (key.trim(), value.trim());
        let Some(sec) = section else {
            if interfaces.is_empty() && peers.is_empty() {
                err(n, format!("{} appears before any [Interface] or [Peer]", describe_key(key)));
            }
            // Keys under an unknown section were already reported with it.
            continue;
        };
        let allowed = if sec == Section::Interface { INTERFACE_KEYS } else { PEER_KEYS };
        let Some(k) = canonical(key, allowed) else {
            let where_ = if sec == Section::Interface { "[Interface]" } else { "[Peer]" };
            let msg = if REFUSED_KEYS.iter().any(|r| r.eq_ignore_ascii_case(key)) {
                format!("{} is not allowed (Sluice never runs hooks or custom routing)", describe_key(key))
            } else {
                format!("{} is not allowed in {where_}", describe_key(key))
            };
            err(n, msg);
            continue;
        };
        let bad = |what: &str| format!("`{k}` is not {what}");
        match sec {
            Section::Interface => {
                let iface = interfaces.last_mut().expect("section implies an entry");
                match k {
                    "PrivateKey" => {
                        if iface.private_key.is_some() {
                            err(n, "`PrivateKey` is given twice".into());
                        } else {
                            match Key::parse(value) {
                                Some(key) => iface.private_key = Some(key),
                                None => err(n, bad("a valid WireGuard key")),
                            }
                        }
                    }
                    "Address" => match list::<IpNet>(value) {
                        Some(mut v) => iface.addresses.append(&mut v),
                        None => err(n, bad("a comma-separated list of addresses")),
                    },
                    "DNS" => match list::<IpAddr>(value) {
                        Some(mut v) => iface.dns.append(&mut v),
                        None => err(n, bad("a comma-separated list of IP addresses (search domains aren't supported)")),
                    },
                    "MTU" => match value.parse::<u16>() {
                        Ok(m) if (576..=9000).contains(&m) && iface.mtu.is_none() => iface.mtu = Some(m),
                        Ok(_) if iface.mtu.is_some() => err(n, "`MTU` is given twice".into()),
                        _ => err(n, bad("a number between 576 and 9000")),
                    },
                    _ => unreachable!(),
                }
            }
            Section::Peer => {
                let peer = peers.last_mut().expect("section implies an entry");
                match k {
                    "PublicKey" | "PresharedKey" => {
                        let slot = if k == "PublicKey" { &mut peer.public_key } else { &mut peer.preshared_key };
                        if slot.is_some() {
                            err(n, format!("`{k}` is given twice"));
                        } else {
                            match Key::parse(value) {
                                Some(key) => *slot = Some(key),
                                None => err(n, bad("a valid WireGuard key")),
                            }
                        }
                    }
                    "Endpoint" => {
                        if peer.endpoint.is_some() {
                            err(n, "`Endpoint` is given twice".into());
                        } else {
                            match Endpoint::parse(value) {
                                Some(e) => peer.endpoint = Some(e),
                                None => err(n, bad("`host:port`")),
                            }
                        }
                    }
                    "AllowedIPs" => match list::<IpNet>(value) {
                        Some(mut v) => peer.allowed_ips.append(&mut v),
                        None => err(n, bad("a comma-separated list of addresses")),
                    },
                    "PersistentKeepalive" => {
                        let v = if value.eq_ignore_ascii_case("off") { Ok(0) } else { value.parse::<u16>() };
                        match v {
                            Ok(_) if peer.persistent_keepalive.is_some() => err(n, "`PersistentKeepalive` is given twice".into()),
                            Ok(s) => peer.persistent_keepalive = Some(s),
                            Err(_) => err(n, bad("a number of seconds or `off`")),
                        }
                    }
                    _ => unreachable!(),
                }
            }
        }
    }

    let mut whole = |message: &str| {
        errors.push(ConfigError { line: None, message: message.to_owned() });
    };
    match interfaces.len() {
        0 => whole("there is no [Interface] section"),
        1 => {}
        _ => {
            for extra in &interfaces[1..] {
                errors.push(ConfigError { line: Some(extra.line), message: "only one [Interface] section is allowed".into() });
            }
        }
    }
    if peers.is_empty() {
        errors.push(ConfigError { line: None, message: "there is no [Peer] section".into() });
    }
    let iface = interfaces.into_iter().next();
    if let Some(iface) = &iface {
        let mut missing = |k: &str| errors.push(ConfigError { line: Some(iface.line), message: format!("[Interface] has no `{k}`") });
        if iface.private_key.is_none() {
            missing("PrivateKey");
        }
        if iface.addresses.is_empty() {
            missing("Address");
        }
    }
    for p in &peers {
        let mut missing = |k: &str| errors.push(ConfigError { line: Some(p.line), message: format!("[Peer] has no `{k}`") });
        if p.public_key.is_none() {
            missing("PublicKey");
        }
        if p.endpoint.is_none() {
            missing("Endpoint");
        }
        if p.allowed_ips.is_empty() {
            missing("AllowedIPs");
        }
    }

    if !errors.is_empty() {
        return Err(errors);
    }
    let iface = iface.expect("checked above");
    Ok(WgConfig {
        private_key: iface.private_key.expect("checked above"),
        addresses: iface.addresses,
        dns: if iface.dns.is_empty() { vec![DEFAULT_DNS] } else { iface.dns },
        mtu: iface.mtu,
        peers: peers
            .into_iter()
            .map(|p| Peer {
                public_key: p.public_key.expect("checked above"),
                preshared_key: p.preshared_key,
                endpoint: p.endpoint.expect("checked above"),
                allowed_ips: p.allowed_ips,
                persistent_keepalive: p.persistent_keepalive.unwrap_or(DEFAULT_KEEPALIVE),
            })
            .collect(),
    })
}

fn join<T: fmt::Display>(items: &[T]) -> String {
    items.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ")
}

impl WgConfig {
    /// The normalized file written to `/etc/sluice/wg.conf`.
    pub fn to_quick(&self) -> String {
        let mut s = String::from("# Written by sluicectl set-config. Edit through the Sluice app.\n");
        s.push_str("[Interface]\n");
        let _ = writeln!(s, "PrivateKey = {}", self.private_key.as_base64());
        let _ = writeln!(s, "Address = {}", join(&self.addresses));
        let _ = writeln!(s, "DNS = {}", join(&self.dns));
        if let Some(m) = self.mtu {
            let _ = writeln!(s, "MTU = {m}");
        }
        for p in &self.peers {
            s.push_str("\n[Peer]\n");
            self.write_peer(&mut s, p);
        }
        s
    }

    /// Input for `wg setconf`: only the keys `wg` itself understands.
    pub fn to_setconf(&self) -> String {
        let mut s = String::from("[Interface]\n");
        let _ = writeln!(s, "PrivateKey = {}", self.private_key.as_base64());
        for p in &self.peers {
            s.push_str("\n[Peer]\n");
            self.write_peer(&mut s, p);
        }
        s
    }

    fn write_peer(&self, s: &mut String, p: &Peer) {
        let _ = writeln!(s, "PublicKey = {}", p.public_key.as_base64());
        if let Some(psk) = &p.preshared_key {
            let _ = writeln!(s, "PresharedKey = {}", psk.as_base64());
        }
        let _ = writeln!(s, "Endpoint = {}", p.endpoint.as_str());
        let _ = writeln!(s, "AllowedIPs = {}", join(&p.allowed_ips));
        let _ = writeln!(s, "PersistentKeepalive = {}", p.persistent_keepalive);
    }

    pub fn mtu_or_default(&self) -> u16 {
        self.mtu.unwrap_or(DEFAULT_MTU)
    }

    pub fn has_ipv4(&self) -> bool {
        self.addresses.iter().any(|a| a.addr.is_ipv4())
    }

    pub fn has_ipv6(&self) -> bool {
        self.addresses.iter().any(|a| a.addr.is_ipv6())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Throwaway keys generated for these tests only.
    const PRIV: &str = "yAnz5TF+lXXJte14tji3zlMNq+hd2rYUIgJBgB3fBmk=";
    const PUB: &str = "xTIBA5rboUvnH4htodjb6e697QjLERt1NAB4mZqp8Dg=";
    const PSK: &str = "FpCyhws9cxwWoV4xELtfJvjJN+zQVRPISllRWgeopVE=";

    fn proton() -> String {
        format!(
            "[Interface]\n\
             # Key for laptop\n\
             # Bouncing = 1\n\
             # NetShield = 1\n\
             PrivateKey = {PRIV}\n\
             Address = 10.2.0.2/32, 2a07:b944::2:2/128\n\
             DNS = 10.2.0.1\n\
             \n\
             [Peer]\n\
             # JP#42\n\
             PublicKey = {PUB}\n\
             AllowedIPs = 0.0.0.0/0, ::/0\n\
             Endpoint = 203.0.113.7:51820\n"
        )
    }

    fn errs(text: &str) -> Vec<String> {
        parse(text).unwrap_err().iter().map(ToString::to_string).collect()
    }

    #[test]
    fn accepts_proton_config_and_normalizes() {
        let c = parse(&proton()).unwrap();
        assert_eq!(c.addresses.len(), 2);
        assert!(c.has_ipv4() && c.has_ipv6());
        assert_eq!(c.dns, vec!["10.2.0.1".parse::<IpAddr>().unwrap()]);
        assert_eq!(c.peers[0].persistent_keepalive, 25);
        assert_eq!(c.peers[0].endpoint.as_str(), "203.0.113.7:51820");
        let out = c.to_quick();
        assert!(out.contains("PersistentKeepalive = 25\n"));
        assert!(out.contains("Address = 10.2.0.2/32, 2a07:b944::2:2/128\n"));
        // Normalizing is stable.
        assert_eq!(parse(&out).unwrap(), c);
    }

    #[test]
    fn defaults_dns_and_keeps_explicit_keepalive() {
        let text = proton().replace("DNS = 10.2.0.1\n", "").replace(
            "Endpoint = 203.0.113.7:51820\n",
            "Endpoint = vpn.example.net:51820\nPersistentKeepalive = off\nPresharedKey = PSK\n".replace("PSK", PSK).as_str(),
        );
        let c = parse(&text).unwrap();
        assert_eq!(c.dns, vec![DEFAULT_DNS]);
        assert_eq!(c.peers[0].persistent_keepalive, 0);
        assert!(c.peers[0].preshared_key.is_some());
        assert_eq!(c.peers[0].endpoint.as_str(), "vpn.example.net:51820");
    }

    #[test]
    fn keys_are_case_insensitive() {
        let c = parse(&proton().replace("PrivateKey", "privatekey").replace("[Peer]", "[peer]"));
        assert!(c.is_ok());
    }

    #[test]
    fn rejects_hooks_and_other_keys() {
        for key in ["PostUp", "PreUp", "PreDown", "PostDown", "Table", "SaveConfig", "ListenPort", "FwMark"] {
            let text = proton().replace("DNS = 10.2.0.1\n", &format!("DNS = 10.2.0.1\n{key} = iptables -F\n"));
            let e = errs(&text);
            assert_eq!(e.len(), 1, "{key}: {e:?}");
            assert!(e[0].starts_with("line 8: "), "{e:?}");
            assert!(e[0].contains(&format!("`{key}`")), "{e:?}");
            assert!(!e[0].contains("iptables"), "{e:?}");
        }
        let e = errs(&proton().replace("[Peer]", "[Peer]\nPostUp = x"));
        assert!(e[0].contains("`PostUp` is not allowed"));
        // A peer key in [Interface] is refused too.
        let e = errs(&proton().replace("DNS = 10.2.0.1", "Endpoint = 1.2.3.4:5"));
        assert!(e[0].contains("`Endpoint` is not allowed in [Interface]"), "{e:?}");
    }

    #[test]
    fn reports_missing_parts() {
        let e = errs("[Interface]\nDNS = 1.1.1.1\n");
        assert!(e.contains(&"line 1: [Interface] has no `PrivateKey`".to_owned()), "{e:?}");
        assert!(e.contains(&"line 1: [Interface] has no `Address`".to_owned()), "{e:?}");
        assert!(e.contains(&"there is no [Peer] section".to_owned()), "{e:?}");
        let e = errs(&format!("[Interface]\nPrivateKey = {PRIV}\nAddress = 10.0.0.2/32\n[Peer]\nPublicKey = {PUB}\n"));
        assert!(e.contains(&"line 4: [Peer] has no `Endpoint`".to_owned()), "{e:?}");
        assert!(e.contains(&"line 4: [Peer] has no `AllowedIPs`".to_owned()), "{e:?}");
        assert!(errs("").contains(&"there is no [Interface] section".to_owned()));
        let two = format!("{}\n[Interface]\nPrivateKey = {PRIV}\nAddress = 10.0.0.3/32\n", proton());
        assert!(errs(&two).iter().any(|e| e.contains("only one [Interface]")));
    }

    #[test]
    fn rejects_bad_values() {
        let cases = [
            ("Address = 10.2.0.2/32, 2a07:b944::2:2/128", "Address = 10.2.0.2/33", "`Address`"),
            ("DNS = 10.2.0.1", "DNS = 10.2.0.1, corp.example", "`DNS`"),
            ("Endpoint = 203.0.113.7:51820", "Endpoint = 203.0.113.7", "`Endpoint`"),
            ("Endpoint = 203.0.113.7:51820", "Endpoint = bad_host:1", "`Endpoint`"),
            ("AllowedIPs = 0.0.0.0/0, ::/0", "AllowedIPs = 0.0.0.0/0,", "`AllowedIPs`"),
            ("DNS = 10.2.0.1", "DNS = 10.2.0.1\nMTU = 100", "`MTU`"),
        ];
        for (from, to, expect) in cases {
            let e = errs(&proton().replace(from, to));
            assert!(e.iter().any(|m| m.contains(expect)), "{to}: {e:?}");
        }
        // A key of the wrong length.
        let e = errs(&proton().replace(PUB, "AAAA"));
        assert!(e[0].contains("`PublicKey` is not a valid WireGuard key"), "{e:?}");
    }

    #[test]
    fn accepts_ipv6_endpoint() {
        let c = parse(&proton().replace("203.0.113.7:51820", "[2001:db8::1]:51820")).unwrap();
        assert_eq!(c.peers[0].endpoint.as_str(), "[2001:db8::1]:51820");
    }

    /// No error, on any path, ever contains the private key or a part of it.
    #[test]
    fn errors_never_echo_the_private_key() {
        let fragment = &PRIV[..20];
        let bad_inputs = [
            // Key on a line of its own, without `Key =`.
            format!("[Interface]\n{PRIV}\n"),
            // Key used as a key name.
            format!("[Interface]\n{PRIV} = 1\n"),
            format!("[Interface]\n{} = x\n", &PRIV[..43]),
            // Key in an unknown section, and before any section.
            format!("[{PRIV}]\nPrivateKey = {PRIV}\n"),
            format!("PrivateKey = {PRIV}\n"),
            format!("{PRIV}=\n"),
            // Truncated or corrupted key.
            format!("[Interface]\nPrivateKey = {}\n", &PRIV[..40]),
            format!("[Interface]\nPrivateKey = {PRIV}{PRIV}\n"),
            // Duplicate key.
            format!("[Interface]\nPrivateKey = {PRIV}\nPrivateKey = {PRIV}\n"),
            // Key in a field that isn't a key.
            format!("[Interface]\nAddress = {PRIV}\nDNS = {PRIV}\nMTU = {PRIV}\n[Peer]\nEndpoint = {PRIV}\nAllowedIPs = {PRIV}\nPersistentKeepalive = {PRIV}\n"),
            format!("[Interface]\nPostUp = echo {PRIV}\n"),
        ];
        for input in &bad_inputs {
            let e = parse(input).unwrap_err();
            for m in &e {
                let s = m.to_string();
                assert!(!s.contains(fragment), "leaked in {s:?} for input {input:?}");
            }
        }
        // Debug output of a parsed config doesn't show keys either.
        let c = parse(&proton()).unwrap();
        let dbg = format!("{c:?}");
        assert!(!dbg.contains(fragment) && !dbg.contains(&PUB[..20]));
    }

    #[test]
    fn setconf_has_only_wg_keys() {
        let c = parse(&proton()).unwrap();
        let s = c.to_setconf();
        assert!(s.contains(&format!("PrivateKey = {PRIV}")));
        for k in ["Address", "DNS", "MTU"] {
            assert!(!s.contains(k), "{k} in {s}");
        }
        assert!(s.contains("Endpoint = 203.0.113.7:51820"));
    }
}
