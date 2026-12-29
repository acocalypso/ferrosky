// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Command line of the daemon.

use clap::Parser;
use std::path::PathBuf;

/// The Ferrosky daemon.
#[derive(Parser, Debug)]
#[command(
    name = "ferroskyd",
    version,
    about = "Ferrosky astrophotography daemon"
)]
#[allow(clippy::struct_excessive_bools)]
pub struct Cli {
    /// Instance name (`[a-z0-9-]{1,32}`); several instances can run side by side.
    #[arg(
        long,
        env = "FERROSKY_INSTANCE",
        default_value = "default",
        allow_hyphen_values = true
    )]
    pub instance: String,
    /// Configuration file (default: `<config root>/<instance>/ferroskyd.toml`).
    #[arg(long, value_name = "FILE")]
    pub config: Option<PathBuf>,
    /// Put every directory (config, data, images, logs, run) below this directory.
    #[arg(long, value_name = "DIR")]
    pub data_dir: Option<PathBuf>,
    /// API port (default: 7420 + the instance's slot).
    #[arg(long, value_name = "N")]
    pub port: Option<u16>,
    /// Log to the console in the human-readable format (the default unless `--service`).
    #[arg(long, conflicts_with = "service")]
    pub foreground: bool,
    /// Run as a system service: service directories, compact logs.
    #[arg(long)]
    pub service: bool,
    /// Run under the Windows Service Control Manager.
    #[cfg(windows)]
    #[arg(long, requires = "service", conflicts_with = "desktop", hide = true)]
    pub windows_service: bool,
    /// Run the library of one device vendor for a daemon, which starts this itself.
    #[arg(long, value_name = "VENDOR", hide = true)]
    pub sdk_host: Option<String>,
    /// Run for another instance on this computer, which starts this itself.
    #[arg(long, hide = true, conflicts_with = "desktop")]
    pub child: bool,
    /// With `--child`: accept connections from this computer only, like the desktop daemon.
    #[arg(long, hide = true, requires = "child")]
    pub local: bool,
    /// Run for the current desktop user on authenticated loopback with a GUI lease.
    #[arg(long, conflicts_with = "service")]
    pub desktop: bool,
    /// Register the device simulator and select `sim:*` devices for empty slots.
    #[arg(long)]
    pub sim: bool,
    /// Print a freshly minted admin token (valid 24 h) on stdout. The first start always
    /// prints the initial admin token.
    #[arg(long)]
    pub print_token: bool,
}
