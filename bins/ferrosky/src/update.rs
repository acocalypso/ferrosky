// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! `ferrosky update`: look for a new version and install it.

use anyhow::{Context as _, bail};
use clap::{Args, Subcommand};
use ferrosky_app::updates::installation::Installation;
use ferrosky_app::updates::{Channel, Release, ReleaseSource, UpdateError, installed_version};

use crate::daemon::block_on;
use crate::i18n::{Language, say};

#[derive(Args)]
pub(super) struct Update {
    #[command(subcommand)]
    command: Option<Internal>,
    /// Only say whether there is a new version.
    #[arg(long, conflicts_with = "yes")]
    check: bool,
    /// Install without asking.
    #[arg(long, short)]
    yes: bool,
    /// Which releases count: finished ones (stable) or pre-releases too (beta). Before 1.0 it is
    /// beta.
    #[arg(long, value_enum)]
    channel: Option<ChannelArg>,
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum ChannelArg {
    Stable,
    Beta,
}

#[derive(Subcommand)]
enum Internal {
    /// Work on the request of the daemon. Started by systemd.
    #[command(hide = true)]
    Service,
}

pub(super) fn run(args: &Update) -> anyhow::Result<String> {
    if let Some(Internal::Service) = args.command {
        return service();
    }
    let language = Language::detect();
    let source = ReleaseSource::from_env().context(say!(language, "cli-update-no-source"))?;
    let installed = installed_version();
    let channel = match args.channel {
        Some(ChannelArg::Stable) => Channel::Stable,
        Some(ChannelArg::Beta) => Channel::Beta,
        None => Channel::default(),
    };
    let release = block_on(async {
        let http = source.client()?;
        Ok(source.latest(&http, channel).await?)
    })?;
    let Some(release) = release.filter(|release| release.is_newer_than(&installed)) else {
        return Ok(format!(
            "{} ({installed})",
            say!(language, "cli-update-current")
        ));
    };
    println!("Ferrosky {installed} -> {}\n", release.version);
    for change in release.changes_since(&installed) {
        println!("{}\n{}\n", change.version, change.notes.trim());
    }
    if args.check {
        return Ok(String::new());
    }
    let installation = Installation::detect();
    if installation.format().is_none() || matches!(installation, Installation::AppImage(_)) {
        return Ok(format!(
            "{}\n{}/tag/v{}",
            say!(language, "cli-update-cannot"),
            source.page(),
            release.version
        ));
    }
    println!("{}", say!(language, "cli-update-restarts"));
    if !args.yes && !language.ask(&say!(language, "cli-update-question"), true)? {
        return Ok(say!(language, "cli-update-unchanged"));
    }
    install(language, &source, &release, &installation)
}

/// The packages of a Linux distribution: download, install, and go back if the daemon does not
/// start.
#[cfg(target_os = "linux")]
fn helper(
    source: ReleaseSource,
    installation: &Installation,
) -> anyhow::Result<ferrosky_app::updates::helper::Helper<ferrosky_app::updates::linux::Linux>> {
    use ferrosky_app::updates::{helper::Helper, linux::Linux};
    Ok(Helper {
        places: ferrosky_app::updates::helper::Places::default(),
        source,
        format: installation.format().context(UpdateError::NotSupported)?,
        components: installation.components(),
        installed: installed_version(),
        host: Linux {
            pacman: *installation == Installation::Pacman,
        },
    })
}

/// Only one update at a time, whoever started it.
#[cfg(target_os = "linux")]
fn lock() -> anyhow::Result<std::fs::File> {
    let file = std::fs::File::create("/run/ferrosky-update.lock")
        .context(say!(Language::detect(), "cli-update-needs-root"))?;
    file.try_lock()
        .context(say!(Language::detect(), "cli-update-another"))?;
    Ok(file)
}

#[cfg(target_os = "linux")]
fn service() -> anyhow::Result<String> {
    let _lock = lock()?;
    let installation = Installation::detect();
    let Some(source) = ReleaseSource::from_env() else {
        // The request would start this program again and again.
        let request = ferrosky_app::updates::helper::Places::default().request;
        let _ = std::fs::remove_file(request);
        bail!(UpdateError::NoSource);
    };
    if !installation.is_linux_package() {
        bail!(UpdateError::NotSupported);
    }
    let mut helper = helper(source, &installation)?;
    block_on(async { Ok(helper.serve().await?) })?;
    Ok(String::new())
}

#[cfg(not(target_os = "linux"))]
fn service() -> anyhow::Result<String> {
    bail!("only used on Linux")
}

#[cfg(target_os = "linux")]
fn install(
    language: Language,
    source: &ReleaseSource,
    release: &Release,
    installation: &Installation,
) -> anyhow::Result<String> {
    let _lock = lock()?;
    let mut helper = helper(source.clone(), installation)?;
    println!("{}", say!(language, "cli-update-downloading"));
    block_on(async { Ok(helper.download(&release.version).await?) })?;
    println!("{}", say!(language, "cli-update-installing"));
    helper.install(&release.version)?;
    Ok(format!(
        "{} {}",
        say!(language, "cli-update-installed"),
        release.version
    ))
}

/// Start the installer of the system with the checked file.
#[cfg(not(target_os = "linux"))]
fn install(
    language: Language,
    source: &ReleaseSource,
    release: &Release,
    installation: &Installation,
) -> anyhow::Result<String> {
    let format = installation.format().context(UpdateError::NotSupported)?;
    let packages = release.packages_for(format, &installation.components())?;
    let folder = std::env::temp_dir().join("ferrosky-update");
    println!("{}", say!(language, "cli-update-downloading"));
    let files = block_on(async {
        let http = source.client()?;
        let never = ferrosky_app::updates::CancellationToken::new();
        Ok(
            ferrosky_app::updates::feed::download(&http, &packages, &folder, &never, &|_| {})
                .await?,
        )
    })?;
    let file = files.first().context(UpdateError::NoPackage)?;
    ferrosky_app::updates::open_installer(file, false)?;
    Ok(say!(language, "cli-update-installer-runs"))
}
