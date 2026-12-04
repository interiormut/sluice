//! Fixed names and paths of an installed Sluice system. See `docs/api.md`,
//! "Distribution and install".

/// Network namespace, user and group.
pub const NAMESPACE: &str = "sluice";
pub const USER: &str = "sluice";
pub const GROUP: &str = "sluice";

/// The namespace as `ip netns` creates it; `sluiced.service` joins it with
/// `NetworkNamespacePath=`.
pub const NETNS_PATH: &str = "/run/netns/sluice";

/// WireGuard interface inside the namespace.
pub const WG_INTERFACE: &str = "wg0";

/// Default daemon socket (`sluice:sluice`, `0660`).
pub const DEFAULT_SOCKET: &str = "/run/sluiced/sluiced.sock";

/// Status file written by `sluice-netns.service`, read by `sluiced`.
pub const NETNS_STATUS: &str = "/run/sluice-netns/status.json";

/// Root-only config directory and the WireGuard config inside it.
pub const CONFIG_DIR: &str = "/etc/sluice";
pub const WG_CONFIG: &str = "/etc/sluice/wg.conf";

/// Queue, partial files and (by default) finished downloads.
pub const DATA_DIR: &str = "/srv/sluice";

/// Where `sluicectl install` puts both binaries.
pub const BIN_DIR: &str = "/usr/local/bin";
pub const SLUICED_BIN: &str = "/usr/local/bin/sluiced";
pub const SLUICECTL_BIN: &str = "/usr/local/bin/sluicectl";
