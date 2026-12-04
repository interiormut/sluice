//! `sluiced`: the download daemon. Runs as `sluice` inside the `sluice`
//! network namespace. See `docs/api.md`, layer 1.

fn main() {
    eprintln!(
        "sluiced {} (API v{}): not implemented yet",
        env!("CARGO_PKG_VERSION"),
        sluice_proto::API_VERSION
    );
    std::process::exit(1);
}
