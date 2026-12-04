//! `sluicectl`: the root-only tool. Runs the namespace service and manages
//! the WireGuard config, install and update. See `docs/api.md`,
//! "VPN management".

mod config;
mod files;
mod install;
mod netns;
mod sys;
mod update;
mod wgconf;

use std::path::Path;

use clap::{Parser, Subcommand};
use sluice_proto::ctl::EXIT_OK;

use crate::sys::{Context as _, Error, Result, Root, System, require_root};

#[derive(Parser)]
#[command(name = "sluicectl", version, about = "Root tool for Sluice: VPN namespace, WireGuard config, install and update")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the `sluice` network namespace (sluice-netns.service).
    Netns {
        /// Tear the namespace down instead (ExecStopPost).
        #[arg(long)]
        down: bool,
    },
    /// Set the WireGuard config from stdin, then restart the services.
    SetConfig,
    /// Remove the WireGuard config, then restart the services.
    ClearConfig,
    /// Install or upgrade from the directory this sluicectl is in.
    Install,
    /// Remove Sluice. Keeps /srv/sluice and /etc/sluice unless --purge.
    Uninstall {
        /// Also delete downloads, the WireGuard config, and the sluice user.
        #[arg(long)]
        purge: bool,
    },
    /// Update to the latest release, or to --to VERSION.
    Update {
        #[arg(long, value_name = "VERSION")]
        to: Option<String>,
        #[arg(long)]
        allow_downgrade: bool,
    },
}

fn run(cli: Cli) -> Result<()> {
    require_root()?;
    let mut sys = System;
    let root = Root::system();
    match cli.command {
        Command::Netns { down: true } => {
            netns::down(&mut sys);
            Ok(())
        }
        Command::Netns { down: false } => netns::run_service(&mut sys),
        Command::SetConfig => {
            let text = config::read_limited(std::io::stdin().lock())?;
            config::set_config(&mut sys, &root, &text)
        }
        Command::ClearConfig => config::clear_config(&mut sys, &root),
        Command::Install => {
            let exe = std::env::current_exe().ctx("finding sluicectl's own path")?;
            let dir = exe.parent().unwrap_or(Path::new("/"));
            let notes = install::install(&mut sys, &root, dir, &install::Invoker::from_env())?;
            println!("Sluice {} is installed and running.", env!("CARGO_PKG_VERSION"));
            notes.iter().for_each(|n| println!("{n}"));
            Ok(())
        }
        Command::Uninstall { purge } => {
            let notes = install::uninstall(&mut sys, &root, purge)?;
            println!("Sluice is uninstalled.");
            notes.iter().for_each(|n| println!("{n}"));
            Ok(())
        }
        Command::Update { to, allow_downgrade } => update::update(&update::Options { to, allow_downgrade }),
    }
}

fn main() {
    let cli = Cli::parse();
    match run(cli) {
        Ok(()) => std::process::exit(EXIT_OK),
        Err(Error { code, message }) => {
            eprintln!("sluicectl: {message}");
            std::process::exit(code);
        }
    }
}
