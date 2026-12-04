//! The HTTP client: reqwest with our own resolver, so every lookup goes to
//! the in-tunnel DNS server and never to `getaddrinfo`, and with target
//! filtering on every resolved address, IP literal and redirect.

use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use hickory_resolver::TokioResolver;
use hickory_resolver::config::{NameServerConfig, ResolverConfig};
use hickory_resolver::net::runtime::TokioRuntimeProvider;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use url::{Host, Url};

use crate::filter::Filter;

pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
pub const READ_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_REDIRECTS: usize = 10;

/// Why a URL can't be fetched. `Blocked` maps to `blocked_target`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UrlProblem {
    Invalid(String),
    Blocked(String),
}

impl std::fmt::Display for UrlProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(m) | Self::Blocked(m) => f.write_str(m),
        }
    }
}

/// Checks what can be checked without a lookup: scheme, host, and IP
/// literals against the filter.
pub fn check_url(url: &Url, filter: &Filter) -> Result<(), UrlProblem> {
    if !matches!(url.scheme(), "http" | "https") {
        return Err(UrlProblem::Invalid(format!("{url} is not an http or https URL")));
    }
    let ip: IpAddr = match url.host() {
        None => return Err(UrlProblem::Invalid(format!("{url} has no host"))),
        Some(Host::Domain(d)) => {
            // "localhost" never needs DNS to be blocked.
            if d.eq_ignore_ascii_case("localhost") || d.to_ascii_lowercase().ends_with(".localhost") {
                return Err(UrlProblem::Blocked(format!("{d} is a local address")));
            }
            return Ok(());
        }
        Some(Host::Ipv4(v4)) => v4.into(),
        Some(Host::Ipv6(v6)) => v6.into(),
    };
    if filter.is_blocked(ip) {
        return Err(UrlProblem::Blocked(format!("{ip} is a local or private address")));
    }
    Ok(())
}

/// Resolves only through the in-tunnel DNS servers, then drops filtered
/// addresses.
pub struct TunnelResolver {
    inner: RwLock<Option<(Vec<IpAddr>, TokioResolver)>>,
    filter: Filter,
}

impl TunnelResolver {
    pub fn new(filter: Filter) -> Self {
        Self { inner: RwLock::new(None), filter }
    }

    /// Points the resolver at new DNS servers. An empty list means no
    /// resolution at all.
    pub fn set_servers(&self, servers: &[IpAddr]) {
        let mut inner = self.inner.write().expect("not poisoned");
        if inner.as_ref().map(|(s, _)| s.as_slice()) == Some(servers) {
            return;
        }
        *inner = if servers.is_empty() {
            None
        } else {
            let cfg = ResolverConfig::from_parts(
                None,
                vec![],
                servers.iter().map(|&ip| NameServerConfig::udp_and_tcp(ip)).collect(),
            );
            match TokioResolver::builder_with_config(cfg, TokioRuntimeProvider::default()).build() {
                Ok(r) => Some((servers.to_vec(), r)),
                Err(e) => {
                    eprintln!("can't build resolver: {e}");
                    None
                }
            }
        };
    }

    fn current(&self) -> Option<TokioResolver> {
        self.inner.read().expect("not poisoned").as_ref().map(|(_, r)| r.clone())
    }
}

#[derive(Debug)]
pub struct BlockedTarget(pub String);

impl std::fmt::Display for BlockedTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for BlockedTarget {}

impl Resolve for TunnelResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let resolver = self.current();
        let filter = self.filter.clone();
        let host = name.as_str().to_owned();
        Box::pin(async move {
            let resolver = resolver.ok_or("no DNS server: the VPN is not configured")?;
            let lookup = resolver.lookup_ip(host.as_str()).await?;
            let all: Vec<IpAddr> = lookup.iter().collect();
            let allowed: Vec<SocketAddr> =
                all.iter().filter(|ip| !filter.is_blocked(**ip)).map(|&ip| SocketAddr::new(ip, 0)).collect();
            if allowed.is_empty() && !all.is_empty() {
                return Err(Box::new(BlockedTarget(format!("{host} resolves to a local or private address")))
                    as Box<dyn std::error::Error + Send + Sync>);
            }
            Ok(Box::new(allowed.into_iter()) as Addrs)
        })
    }
}

/// Whether a reqwest error (or anything it wraps) is a filtered target.
pub fn is_blocked(err: &(dyn std::error::Error + 'static)) -> Option<String> {
    let mut cur: Option<&(dyn std::error::Error + 'static)> = Some(err);
    while let Some(e) = cur {
        if let Some(b) = e.downcast_ref::<BlockedTarget>() {
            return Some(b.0.clone());
        }
        cur = e.source();
    }
    None
}

pub struct Net {
    pub client: reqwest::Client,
    pub resolver: Arc<TunnelResolver>,
    pub filter: Filter,
}

impl Net {
    pub fn new(filter: Filter) -> Self {
        let resolver = Arc::new(TunnelResolver::new(filter.clone()));
        let redirect_filter = filter.clone();
        let policy = reqwest::redirect::Policy::custom(move |attempt| {
            if attempt.previous().len() >= MAX_REDIRECTS {
                return attempt.error("too many redirects");
            }
            match check_url(attempt.url(), &redirect_filter) {
                Ok(()) => attempt.follow(),
                Err(UrlProblem::Blocked(m)) => attempt.error(BlockedTarget(format!("redirected to {m}"))),
                Err(UrlProblem::Invalid(m)) => attempt.error(m),
            }
        });
        let client = reqwest::Client::builder()
            .dns_resolver(resolver.clone())
            .no_proxy()
            .redirect(policy)
            .connect_timeout(CONNECT_TIMEOUT)
            .read_timeout(READ_TIMEOUT)
            .user_agent(concat!("sluiced/", env!("CARGO_PKG_VERSION")))
            .build()
            .expect("static client config is valid");
        Self { client, resolver, filter }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_urls() {
        let f = Filter::default();
        let check = |s: &str| check_url(&Url::parse(s).unwrap(), &f);
        assert!(check("https://example.com/a").is_ok());
        assert!(check("http://1.1.1.1/").is_ok());
        assert!(matches!(check("ftp://example.com/a"), Err(UrlProblem::Invalid(_))));
        assert!(matches!(check("http://127.0.0.1:8080/"), Err(UrlProblem::Blocked(_))));
        assert!(matches!(check("http://[::1]/"), Err(UrlProblem::Blocked(_))));
        assert!(matches!(check("http://10.2.0.1/"), Err(UrlProblem::Blocked(_))));
        assert!(matches!(check("http://localhost/"), Err(UrlProblem::Blocked(_))));
        assert!(matches!(check("http://0x7f000001/"), Err(UrlProblem::Blocked(_))));
        assert!(matches!(check("file:///etc/passwd"), Err(UrlProblem::Invalid(_))));
    }

    #[tokio::test]
    async fn unconfigured_resolver_refuses() {
        let r = TunnelResolver::new(Filter::default());
        let res = r.resolve("example.com".parse().unwrap()).await;
        assert!(res.is_err());
    }
}
