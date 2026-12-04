//! `sluicectl`: the root-only tool. Runs the namespace service and manages
//! the WireGuard config, install and update. See `docs/api.md`,
//! "VPN management".

mod wgconf;

fn main() {
    eprintln!("sluicectl {}: not implemented yet", env!("CARGO_PKG_VERSION"));
    std::process::exit(1);
}
