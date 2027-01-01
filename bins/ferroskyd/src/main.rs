// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! `ferroskyd`: the Ferrosky daemon. CLI -> config -> paths -> instance lock -> logging ->
//! tokens -> [`ferrosky_app::run`].

mod catalog;
mod cli;
mod desktop_indicator;
#[cfg(target_os = "linux")]
mod systemd;

use anyhow::Context as _;
use clap::Parser;
use cli::Cli;
use ferrosky_app::config::{self, PathsConfig};
use ferrosky_app::desktop::{self, DesktopEndpoint, DesktopFiles};
use ferrosky_app::instance::{self, EXIT_ALREADY_RUNNING, InstanceError};
use ferrosky_app::instances::{EXIT_RESTART, Launcher as InstanceLauncher, Place, Ports};
use ferrosky_app::paths::Roots;
use ferrosky_app::shutdown::RunExit;
use ferrosky_app::tokens::TokenStore;
use ferrosky_app::{CoreOptions, InstanceIdentity, logging};
use ferrosky_proto::Scope;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

enum Failure {
    AlreadyRunning(String),
    Other(anyhow::Error),
}

enum LauncherExit {
    Stop,
    /// The main instance starts this one again.
    ChildRestart,
    #[cfg(target_os = "linux")]
    SupervisorRestart,
    #[cfg(windows)]
    ServiceRestart,
}

#[derive(Default)]
struct Launcher {
    #[cfg(windows)]
    scm: Option<ferrosky_win_service::Lifecycle>,
}

impl From<anyhow::Error> for Failure {
    fn from(e: anyhow::Error) -> Self {
        Self::Other(e)
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    if cli.sdk_host.is_some() {
        // The name only shows in the list of processes; the daemon sends what to load.
        return ferrosky_app::sdk::serve_host();
    }
    #[cfg(windows)]
    if cli.windows_service {
        return match start_windows_service(cli) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("ferroskyd: Windows service: {error:#}");
                ExitCode::FAILURE
            }
        };
    }
    match real_main(&cli, &Launcher::default()) {
        Ok(LauncherExit::Stop) => ExitCode::SUCCESS,
        Ok(LauncherExit::ChildRestart) => ExitCode::from(EXIT_RESTART),
        #[cfg(target_os = "linux")]
        Ok(LauncherExit::SupervisorRestart) => ExitCode::from(76),
        #[cfg(windows)]
        Ok(LauncherExit::ServiceRestart) => ExitCode::FAILURE,
        Err(Failure::AlreadyRunning(msg)) => {
            eprintln!("ferroskyd: {msg}");
            ExitCode::from(u8::try_from(EXIT_ALREADY_RUNNING).unwrap_or(75))
        }
        Err(Failure::Other(e)) => {
            eprintln!("ferroskyd: error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(windows)]
fn start_windows_service(cli: Cli) -> anyhow::Result<()> {
    instance::validate_name(&cli.instance).map_err(anyhow::Error::msg)?;
    let name = format!("Ferrosky-{}", cli.instance);
    ferrosky_win_service::run(&name, move |scm| {
        let stop = scm.stop_token();
        let launcher = Launcher { scm: Some(scm) };
        while !stop.is_cancelled() {
            match real_main(&cli, &launcher) {
                Ok(LauncherExit::Stop | LauncherExit::ChildRestart) => return Ok(()),
                Ok(LauncherExit::ServiceRestart) => {}
                Err(Failure::AlreadyRunning(detail)) => anyhow::bail!("{detail}"),
                Err(Failure::Other(error)) => return Err(error),
            }
        }
        Ok(())
    })
}

#[allow(
    clippy::too_many_lines,
    reason = "ordered daemon bootstrap and shutdown"
)]
fn real_main(cli: &Cli, launcher: &Launcher) -> Result<LauncherExit, Failure> {
    #[cfg(not(windows))]
    let _ = launcher;
    instance::validate_name(&cli.instance)
        .map_err(|e| anyhow::anyhow!("invalid --instance: {e}"))?;

    // Config location depends only on the platform (or --data-dir) roots; the file may then
    // relocate data/images/logs.
    let probe = Roots::resolve(
        cli.data_dir.as_deref(),
        &PathsConfig::default(),
        cli.service,
    );
    let config_file = cli
        .config
        .clone()
        .unwrap_or_else(|| probe.paths(&cli.instance).config_file);
    let mut cfg = if cli.service {
        config::load_service(Some(&config_file))?
    } else {
        config::load(Some(&config_file))?
    };
    // A daemon with simulated devices is a test and leaves its computer alone.
    cfg.security.allow_host_power.get_or_insert(!cli.sim);
    // Each library runs in a process of its own, so a broken one cannot take the daemon along.
    if !cli.sim && cfg.drivers.isolate {
        cfg.sdk.get_or_insert_default().detect_installed();
    }
    if cli.desktop || cli.local {
        cfg.security.bind = vec![std::net::Ipv4Addr::LOCALHOST.into()];
        cfg.security.trust_loopback = false;
        cfg.security.allow_from.clear();
        cfg.api.mdns.enabled = false;
        cfg.api.tls = None;
        cfg.sim.get_or_insert_default();
    }
    let roots = Roots::resolve(cli.data_dir.as_deref(), &cfg.paths, cli.service);
    let paths = roots.paths(&cli.instance);
    catalog::resolve(&mut cfg, &paths.data);

    let inst = match instance::acquire(&cli.instance, &roots, cli.port.or(cfg.api.explicit_port()))
    {
        Ok(i) => i,
        Err(e @ InstanceError::AlreadyRunning { .. }) => {
            return Err(Failure::AlreadyRunning(format!(
                "instance '{}': {e}",
                cli.instance
            )));
        }
        Err(e) => return Err(anyhow::Error::from(e).into()),
    };
    paths.ensure_dirs().context("creating directories")?;
    let socket = cli
        .desktop
        .then(|| {
            let bind = |port| std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port));
            match bind(inst.port) {
                Err(error)
                    if cli.port.is_none()
                        && cfg.api.explicit_port().is_none()
                        && error.kind() == std::io::ErrorKind::AddrInUse =>
                {
                    bind(0)
                }
                result => result,
            }
        })
        .transpose()
        .context("reserving desktop listener")?;
    let port = socket
        .as_ref()
        .map(std::net::TcpListener::local_addr)
        .transpose()
        .context("reading desktop listener")?
        .map_or(inst.port, |addr| addr.port());
    let desktop = cli
        .desktop
        .then(|| DesktopFiles::from_config(&config_file))
        .transpose()
        .context("resolving desktop state")?;
    if let Some(files) = &desktop {
        files
            .clear_endpoint()
            .context("clearing stale desktop state")?;
    }
    ferrosky_app::diagnostics::install_panic_hook(ferrosky_app::diagnostics::crash_dir(
        &paths.logs,
    ));

    let log = logging::init(&paths, &cfg.log, !cli.service);
    let (tokens, first_token) = TokenStore::open(&paths.tokens_file)?;
    if let Some(t) = &first_token
        && !cli.desktop
        && !cli.child
    {
        println!("ferroskyd: initial admin token (shown once): {t}");
    }
    // Whoever opens this file with a double click was most likely looking for the desktop app.
    if cfg!(windows)
        && !cli.desktop
        && !cli.child
        && !cli.service
        && std::io::IsTerminal::is_terminal(&std::io::stdout())
    {
        println!(
            "ferroskyd: this is the background service of Ferrosky, without a window of its own. \
             To see and control your equipment, open \"Ferrosky\" from the Start menu."
        );
    }
    if cli.print_token && first_token.is_none() {
        let name = format!("cli-{}", jiff_secs());
        let t = tokens.create(&name, Scope::Admin, Some(Duration::from_hours(24)))?;
        println!("ferroskyd: admin token '{name}' (valid 24 h, shown once): {t}");
    }
    let desktop_token = if cli.desktop {
        tokens.revoke(desktop::TOKEN_NAME)?;
        Some(tokens.create(desktop::TOKEN_NAME, Scope::Admin, None)?)
    } else {
        None
    };
    let tokens = Arc::new(tokens);
    tracing::info!(instance = %inst.name, port, data = %paths.data.display(), "starting");

    let place = place(cli, &probe, &roots, &config_file, &cfg)?;
    let mut opts = CoreOptions::new(
        cfg,
        paths,
        log,
        tokens.clone(),
        InstanceIdentity {
            name: inst.name.clone(),
            id: inst.id,
            port,
        },
    );
    opts.sim = cli.sim;
    opts.service = cli.service;
    opts.place = place;

    let workers = std::thread::available_parallelism()
        .map_or(2, usize::from)
        .min(4);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(workers)
        .enable_all()
        .thread_name("ferroskyd")
        .build()
        .context("starting the async runtime")?;
    #[cfg(target_os = "linux")]
    let supervisor = systemd::Systemd::from_env().context("connecting to systemd")?;
    #[cfg(target_os = "linux")]
    let supervised = supervisor.is_some();
    let desktop_run = desktop.clone();
    #[cfg(windows)]
    let scm = launcher.scm.clone();
    let child = cli.child;
    let result = rt.block_on(ferrosky_app::core::run_with_exit(opts, move |core| {
        if child {
            return Box::pin(ferrosky_api::serve_with_ready(core.clone(), move || {
                core.instances().ready(&core);
                Ok(())
            }));
        }
        #[cfg(windows)]
        if let Some(scm) = scm {
            let stop = scm.stop_token();
            let handle = core.clone();
            drop(tokio::spawn(async move {
                stop.cancelled().await;
                handle.request_shutdown();
            }));
            return Box::pin(ferrosky_api::serve_with_ready(core, move || {
                scm.ready().context("reporting Windows service readiness")
            }));
        }
        if let Some(((files, token), socket)) = desktop_run.zip(desktop_token).zip(socket) {
            let instance_id = core.instance().id;
            let indicator = files.endpoint_path();
            drop(tokio::spawn(desktop::monitor(
                core.clone(),
                files.clone(),
                move || {
                    desktop_indicator::launch(&indicator);
                },
            )));
            return Box::pin(ferrosky_api::server::serve_with_socket(
                core,
                socket,
                move |addresses| {
                    let [std::net::SocketAddr::V4(address)] = addresses else {
                        anyhow::bail!("desktop daemon did not bind exactly one IPv4 socket");
                    };
                    tokio::task::block_in_place(|| {
                        files.publish(&DesktopEndpoint {
                            instance_id,
                            pid: std::process::id(),
                            address: *address,
                            token,
                        })
                    })?;
                    Ok(())
                },
            ));
        }
        #[cfg(target_os = "linux")]
        let serve = {
            let stop = core.shutdown_token();
            ferrosky_api::serve_with_ready(core, move || {
                if let Some(supervisor) = supervisor {
                    supervisor.ready(stop.cancelled_owned())?;
                }
                Ok(())
            })
        };
        #[cfg(not(target_os = "linux"))]
        let serve = ferrosky_api::serve(core);
        Box::pin(serve)
    }));
    // Do not wait for stray blocking tasks.
    rt.shutdown_timeout(Duration::from_millis(500));
    if let Some(files) = &desktop {
        if let Err(error) = files.clear_endpoint() {
            tracing::warn!(%error, "could not clear desktop endpoint");
        }
        if let Err(error) = tokens.revoke(desktop::TOKEN_NAME) {
            tracing::warn!(%error, "could not revoke desktop session token");
        }
    }
    drop(inst);
    match result.map_err(Failure::Other)? {
        RunExit::Stop => Ok(LauncherExit::Stop),
        RunExit::Restart if cli.child => Ok(LauncherExit::ChildRestart),
        #[cfg(target_os = "linux")]
        RunExit::Restart if supervised => Ok(LauncherExit::SupervisorRestart),
        #[cfg(windows)]
        RunExit::Restart if launcher.scm.is_some() => Ok(LauncherExit::ServiceRestart),
        RunExit::Restart => restart(cli).map_err(Failure::Other),
    }
}

/// How this daemon starts further instances, or that another one has started it.
fn place(
    cli: &Cli,
    config_roots: &Roots,
    roots: &Roots,
    config_file: &std::path::Path,
    cfg: &config::DaemonConfig,
) -> anyhow::Result<Place> {
    if cli.child {
        return Ok(Place::Child);
    }
    let mut args = Vec::new();
    if let Some(dir) = &cli.data_dir {
        args.extend(["--data-dir".into(), std::path::absolute(dir)?.into()]);
    }
    for (enabled, option) in [
        (cli.service, "--service"),
        (cli.sim, "--sim"),
        (cli.desktop, "--local"),
    ] {
        if enabled {
            args.push(option.into());
        }
    }
    Ok(Place::Main(Box::new(InstanceLauncher {
        program: std::env::current_exe()?,
        args,
        roots: roots.clone(),
        config_roots: config_roots.clone(),
        config_file: config_file.to_owned(),
        ports: match cli.port.or(cfg.api.explicit_port()) {
            None => Ports::Standard,
            Some(0) => Ports::Free,
            Some(port) => Ports::From(port),
        },
    })))
}

fn restart(cli: &Cli) -> anyhow::Result<LauncherExit> {
    use std::process::Command;
    let mut process = Command::new(std::env::current_exe()?);
    process.arg("--instance").arg(&cli.instance);
    if let Some(config) = &cli.config {
        process.arg("--config").arg(config);
    }
    if let Some(data_dir) = &cli.data_dir {
        process.arg("--data-dir").arg(data_dir);
    }
    if let Some(port) = cli.port {
        process.arg("--port").arg(port.to_string());
    }
    for (enabled, option) in [
        (cli.foreground, "--foreground"),
        (cli.service, "--service"),
        (cli.desktop, "--desktop"),
        (cli.sim, "--sim"),
    ] {
        if enabled {
            process.arg(option);
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        Err(process.exec()).context("restarting ferroskyd")
    }
    #[cfg(not(unix))]
    {
        process.spawn().context("restarting ferroskyd")?;
        Ok(LauncherExit::Stop)
    }
}

fn jiff_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}
