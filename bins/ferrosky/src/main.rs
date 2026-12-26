// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Ferrosky command line: installation, and every operation of a running daemon.

mod daemon;
mod diagnostics;
mod events;
mod i18n;
mod mcp;
mod operations;
mod password;
mod plugin_author;
mod plugins;
mod qr;
mod sdk;
mod service;
mod setup;
mod solvers;
mod tokens;
mod update;

use clap::{Args, Parser, Subcommand};
use i18n::say;
use std::process::ExitCode;

#[derive(Parser)]
#[command(version, about = "Manage and operate a Ferrosky daemon")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Set up this computer: start the daemon, and choose whether browsers and AI programs may
    /// connect. Run it again at any time to change the answers.
    Setup(setup::Setup),
    /// Look for a new version of Ferrosky on this computer and install it.
    Update(update::Update),
    /// Configure daemon startup.
    Service {
        #[command(subcommand)]
        command: ServiceCommand,
    },
    /// Download a diagnostics bundle (logs, state, configuration) from a running daemon.
    Diagnostics(diagnostics::Diagnostics),
    /// List, explain and run any operation of the daemon's API.
    Api {
        #[command(subcommand)]
        command: operations::ApiCommand,
    },
    /// Print live events, one JSON object per line.
    Events(events::Events),
    /// Serve MCP over standard input and output for an agent client, or print its configuration.
    Mcp(mcp::Mcp),
    /// Manage the access tokens of apps and scripts.
    Token {
        #[command(subcommand)]
        command: tokens::TokenCommand,
    },
    /// Set or replace the access password that every further device signs in with.
    Password(password::Password),
    /// Manage plugins: list, catalogue, install, update, rollback, remove, enable, disable,
    /// start, stop and logs.
    Plugin {
        #[command(subcommand)]
        command: plugins::PluginCommand,
    },
    /// Obtain a verified vendor SDK archive.
    Sdk {
        #[command(subcommand)]
        command: SdkCommand,
    },
    /// Plate-solver status and solver data on a running daemon. Nothing is downloaded unless
    /// you run `install`.
    Solvers {
        #[command(subcommand)]
        command: solvers::SolversCommand,
    },
    /// Print the completions of this command for a shell.
    #[command(hide = true)]
    Completions {
        /// The shell.
        shell: clap_complete::Shell,
    },
}

#[derive(Subcommand)]
enum SdkCommand {
    /// Download a published HTTPS archive and verify its SHA-256 digest.
    Fetch(sdk::Fetch),
}

#[derive(Subcommand)]
enum ServiceCommand {
    /// Configure startup for a named daemon instance.
    Install(ServiceOptions),
    /// Stop a named daemon and remove its autostart registration.
    Uninstall(ServiceOptions),
}

#[derive(Args)]
struct ServiceOptions {
    /// Instance name (lowercase letters, digits and hyphens, up to 32 characters).
    #[arg(long, value_parser = instance_name, allow_hyphen_values = true)]
    instance: String,
    /// Use the current user's login session instead of a machine-wide service.
    #[arg(long)]
    user: bool,
}

fn instance_name(name: &str) -> Result<String, String> {
    ferrosky_app::instance::validate_name(name)?;
    Ok(name.to_owned())
}

fn main() -> ExitCode {
    let command = Cli::parse().command;
    // `mcp` and the tools for plugin authors speak English only.
    let language = match &command {
        Command::Mcp(_) => i18n::Language::English,
        Command::Plugin { command } if command.is_for_authors() => i18n::Language::English,
        _ => i18n::Language::detect(),
    };
    let result = match command {
        Command::Setup(args) => setup::run(&args),
        Command::Update(args) => update::run(&args),
        Command::Completions { shell } => {
            complete(shell, &mut std::io::stdout());
            Ok(String::new())
        }
        Command::Service {
            command: ServiceCommand::Install(install),
        } => service::install(&install).map(|text| match language {
            i18n::Language::English => text,
            i18n::Language::German => say!(
                language,
                "cli-service-installed",
                instance = install.instance
            ),
        }),
        Command::Service {
            command: ServiceCommand::Uninstall(uninstall),
        } => service::uninstall(&uninstall).map(|text| match language {
            i18n::Language::English => text,
            i18n::Language::German => say!(
                language,
                "cli-service-removed",
                instance = uninstall.instance
            ),
        }),
        Command::Sdk {
            command: SdkCommand::Fetch(fetch),
        } => sdk::fetch(&fetch),
        Command::Diagnostics(args) => diagnostics::run(&args),
        Command::Api { command } => operations::run(&command),
        Command::Events(args) => events::run(&args),
        Command::Mcp(args) => mcp::run(&args),
        Command::Token { command } => tokens::run(&command),
        Command::Password(args) => password::run(&args),
        Command::Solvers { command } => solvers::run(&command),
        Command::Plugin { command } => plugins::run(&command),
    };
    match result {
        Ok(message) => {
            if !message.is_empty() {
                println!("{message}");
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("ferrosky: {}", language.error(&error));
            ExitCode::FAILURE
        }
    }
}

fn complete(shell: clap_complete::Shell, out: &mut dyn std::io::Write) {
    let mut command = <Cli as clap::CommandFactory>::command();
    clap_complete::generate(shell, &mut command, "ferrosky", out);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The packages install these files. To renew one:
    /// `ferrosky completions bash > packaging/linux/completions/ferrosky.bash`.
    #[test]
    fn the_packaged_completions_are_current() {
        use clap_complete::Shell;
        for (shell, file) in [
            (Shell::Bash, "ferrosky.bash"),
            (Shell::Zsh, "_ferrosky"),
            (Shell::Fish, "ferrosky.fish"),
        ] {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../packaging/linux/completions")
                .join(file);
            let kept = std::fs::read_to_string(path).unwrap();
            let mut now = Vec::new();
            complete(shell, &mut now);
            assert!(
                kept.lines().eq(String::from_utf8(now).unwrap().lines()),
                "{file} is out of date"
            );
        }
    }

    #[test]
    fn diagnostics_arguments() {
        assert!(Cli::try_parse_from(["ferrosky", "diagnostics"]).is_ok());
        assert!(
            Cli::try_parse_from([
                "ferrosky",
                "diagnostics",
                "--out",
                "x.zip",
                "--days",
                "5",
                "--include-incidents",
                "--include-location",
                "--no-guide-logs",
            ])
            .is_ok()
        );
        assert!(Cli::try_parse_from(["ferrosky", "diagnostics", "--days", "0"]).is_err());
        assert!(Cli::try_parse_from(["ferrosky", "diagnostics", "--days", "15"]).is_err());
        assert!(Cli::try_parse_from(["ferrosky", "diagnostics", "--instance", "Bad"]).is_err());
    }

    #[test]
    fn mcp_arguments() {
        assert!(Cli::try_parse_from(["ferrosky", "mcp"]).is_ok());
        assert!(
            Cli::try_parse_from([
                "ferrosky",
                "mcp",
                "--url",
                "http://pi:7420",
                "--token",
                "t",
                "--toolsets",
                "core,sequencer",
            ])
            .is_ok()
        );
        assert!(Cli::try_parse_from(["ferrosky", "mcp", "--instance", "rig2"]).is_ok());
        assert!(Cli::try_parse_from(["ferrosky", "mcp", "config"]).is_ok());
        for client in ["generic", "claude", "vscode"] {
            assert!(Cli::try_parse_from(["ferrosky", "mcp", "config", "--client", client]).is_ok());
        }
        assert!(Cli::try_parse_from(["ferrosky", "mcp", "config", "--client", "emacs"]).is_err());
    }

    #[test]
    fn solvers_arguments() {
        assert!(Cli::try_parse_from(["ferrosky", "solvers", "status"]).is_ok());
        assert!(Cli::try_parse_from(["ferrosky", "solvers", "install", "skyshot"]).is_ok());
        assert!(
            Cli::try_parse_from([
                "ferrosky",
                "solvers",
                "install",
                "skyshot",
                "--package",
                "deep",
                "--url",
                "http://pi:7420",
            ])
            .is_ok()
        );
        assert!(Cli::try_parse_from(["ferrosky", "solvers", "install", "astap"]).is_err());
        assert!(Cli::try_parse_from(["ferrosky", "solvers", "remove", "skyshot"]).is_err());
        assert!(
            Cli::try_parse_from([
                "ferrosky",
                "solvers",
                "remove",
                "skyshot",
                "--package",
                "wide"
            ])
            .is_ok()
        );
    }

    #[test]
    fn plugin_arguments() {
        let ok = |args: &[&str]| {
            let mut all = vec!["ferrosky", "plugin"];
            all.extend_from_slice(args);
            Cli::try_parse_from(all).is_ok()
        };
        for cmd in ["list", "catalog"] {
            assert!(ok(&[cmd]), "{cmd}");
        }
        for cmd in [
            "info", "rollback", "remove", "enable", "disable", "start", "stop", "logs",
        ] {
            assert!(ok(&[cmd, "demo-plugin"]), "{cmd}");
            assert!(!ok(&[cmd]), "{cmd} needs an id");
        }
        assert!(ok(&["logs", "demo-plugin", "--tail", "50"]));
        assert!(ok(&["install", "--id", "demo-plugin"]));
        assert!(ok(&[
            "install",
            "--id",
            "demo-plugin",
            "--version",
            "1.0.0",
            "--accept-permissions"
        ]));
        assert!(ok(&[
            "install",
            "--archive",
            "p.tar.gz",
            "--public-key",
            "RWQ"
        ]));
        assert!(ok(&[
            "install",
            "--archive",
            "p.tar.gz",
            "--signature",
            "p.sig",
            "--no-enable"
        ]));
        assert!(!ok(&["install"]), "install needs a source");
        assert!(!ok(&["install", "--id", "a", "--archive", "p.tar.gz"]));
        assert!(!ok(&["install", "--signature", "p.sig", "--id", "x"]));
        assert!(!ok(&["install", "--id", "x", "--public-key", "RWQ"]));
        assert!(!ok(&["install", "--signature", "p.sig"]));
        assert!(ok(&["update", "demo-plugin"]));
        assert!(ok(&["update", "demo-plugin", "--version", "2.0.0"]));
        assert!(ok(&["update", "demo-plugin", "--archive", "p.zip"]));
        assert!(!ok(&[
            "update",
            "demo-plugin",
            "--version",
            "2.0.0",
            "--archive",
            "p.zip"
        ]));
    }

    #[test]
    fn service_install_requires_a_valid_instance() {
        assert!(Cli::try_parse_from(["ferrosky", "service", "install"]).is_err());
        for name in ["Rig", "../../rig", "rig name", "rig2", "-rig"] {
            let result =
                Cli::try_parse_from(["ferrosky", "service", "install", "--instance", name]);
            assert_eq!(result.is_ok(), matches!(name, "rig2" | "-rig"));
        }
        assert!(
            Cli::try_parse_from([
                "ferrosky",
                "service",
                "uninstall",
                "--instance",
                "rig2",
                "--user",
            ])
            .is_ok()
        );
    }
}
