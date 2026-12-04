//! `sluicectl`: the root-only tool. Runs the namespace service and manages
//! the WireGuard config, install and update. See `docs/api.md`,
//! "VPN management".

fn main() {
    eprintln!(
        "sluicectl {}: not implemented yet (namespace {:?})",
        env!("CARGO_PKG_VERSION"),
        sluice_proto::paths::NAMESPACE
    );
    std::process::exit(1);
}
