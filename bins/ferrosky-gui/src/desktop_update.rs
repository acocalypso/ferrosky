// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Replacing the Ferrosky programs of this computer by a newer version.
//!
//! The daemon of a Linux package installs its own updates. Everywhere else this program does it,
//! with the rights of the person in front of it: it downloads and checks the package, waits until
//! the local daemon has ended, starts the installer of the system and closes.

use ferrosky_app::updates::installation::Installation;
use ferrosky_app::updates::{
    CancellationToken, Release, ReleaseSource, UpdateError, feed, installed_version, open_installer,
};
use semver::Version;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

/// How long the local daemon may take to end once no window uses it.
const DAEMON_ENDS: Duration = Duration::from_secs(20);
/// No fraction is known yet.
const UNKNOWN: u32 = u32::MAX;

/// Progress and stop switch of a running update, shared with the page.
#[derive(Debug)]
pub(crate) struct Run {
    /// Thousandths of the download.
    done: AtomicU32,
    /// Stops the download.
    pub(crate) cancel: CancellationToken,
}

impl Default for Run {
    fn default() -> Self {
        Self {
            done: AtomicU32::new(UNKNOWN),
            cancel: CancellationToken::new(),
        }
    }
}

impl Run {
    /// Part of the download that is there.
    pub(crate) fn fraction(&self) -> Option<f32> {
        let done = self.done.load(Ordering::Relaxed);
        // At most 1000.
        #[allow(clippy::cast_precision_loss)]
        (done != UNKNOWN).then_some(done as f32 / 1000.0)
    }

    fn set(&self, fraction: f64) {
        // 0 to 1000 after the clamp.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let done = (fraction.clamp(0.0, 1.0) * 1000.0) as u32;
        self.done.store(done, Ordering::Relaxed);
    }
}

/// What is left to do after the download.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Next {
    /// Start the Windows installer and close this program; it comes back by itself.
    Installer(PathBuf),
    /// The new version is in place: start it and close this one.
    Restart(PathBuf),
    /// The disk image is open; the person drags Ferrosky into the applications folder.
    ByHand,
}

/// The latest release.
pub(crate) async fn look() -> Result<Release, UpdateError> {
    let source = ReleaseSource::from_env().ok_or(UpdateError::NoSource)?;
    source.release(&source.client()?, None).await
}

/// Whether this program can replace itself. Reads the package lists of Linux.
pub(crate) fn supported(installation: &Installation) -> bool {
    ReleaseSource::from_env().is_some() && installation.format().is_some()
}

/// Everything up to the point where the running programs have to end.
pub(crate) async fn prepare(
    installation: Installation,
    version: Version,
    run: &Run,
) -> Result<Next, UpdateError> {
    if installation.is_linux_package() {
        return with_command().await;
    }
    let source = ReleaseSource::from_env().ok_or(UpdateError::NoSource)?;
    let folder = std::env::temp_dir().join("ferrosky-update");
    fetch(&source, &installation, &version, &folder, run).await
}

async fn fetch(
    source: &ReleaseSource,
    installation: &Installation,
    version: &Version,
    folder: &Path,
    run: &Run,
) -> Result<Next, UpdateError> {
    let format = installation.format().ok_or(UpdateError::NotSupported)?;
    let http = source.client()?;
    let release = source.release(&http, Some(version)).await?;
    if !release.is_newer_than(&installed_version()) {
        return Err(UpdateError::NotOffered(version.to_string()));
    }
    let packages = release.packages_for(format, &installation.components())?;
    // Beside the running file, so that the exchange is one rename on one file system.
    let folder = match installation {
        Installation::AppImage(image) => image.parent().unwrap_or(folder),
        _ => folder,
    };
    let files = feed::download(&http, &packages, folder, &run.cancel, &|f| run.set(f)).await?;
    let file = files.into_iter().next().ok_or(UpdateError::NoPackage)?;
    match installation {
        Installation::AppImage(image) => {
            let image = image.clone();
            tokio::task::spawn_blocking(move || replace(&file, &image).map(|()| image))
                .await
                .map_err(std::io::Error::other)?
                .map(Next::Restart)
                .map_err(UpdateError::Io)
        }
        Installation::Msi => Ok(Next::Installer(file)),
        _ => {
            open_installer(&file, false)?;
            Ok(Next::ByHand)
        }
    }
}

/// Put the new `AppImage` in the place of the old one, which stays beside it as `.previous`. The
/// name of the file does not change, so menu entries keep working.
fn replace(new: &Path, image: &Path) -> std::io::Result<()> {
    if new == image {
        return Ok(());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(new, std::fs::Permissions::from_mode(0o755))?;
    }
    let mut previous = image.as_os_str().to_owned();
    previous.push(".previous");
    std::fs::copy(image, previous)?;
    std::fs::rename(new, image)
}

/// The packages of a Linux distribution without the service: `ferrosky update` with the rights
/// the desktop asks for.
async fn with_command() -> Result<Next, UpdateError> {
    let status = tokio::process::Command::new("pkexec")
        .args(["/usr/bin/ferrosky", "update", "--yes"])
        .stdin(std::process::Stdio::null())
        .status()
        .await
        .map_err(|error| UpdateError::Install(error.to_string()))?;
    match status.code() {
        Some(0) => Ok(Next::Restart(PathBuf::from("/usr/bin/ferrosky-gui"))),
        // Closed without a password, or not allowed to.
        Some(126 | 127) => Err(UpdateError::Cancelled),
        _ => Err(UpdateError::Install(status.to_string())),
    }
}

/// Wait for the local daemon to end, then hand over. This program closes after `Ok`.
pub(crate) async fn finish(next: Next, data_dir: Option<PathBuf>) -> Result<(), UpdateError> {
    let deadline = tokio::time::Instant::now() + DAEMON_ENDS;
    loop {
        let data_dir = data_dir.clone();
        let running = tokio::task::spawn_blocking(move || crate::desktop::daemon_runs(data_dir))
            .await
            .map_err(std::io::Error::other)?
            .map_err(UpdateError::Install)?;
        if !running {
            break;
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(UpdateError::Busy("the local daemon is still working"));
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    match next {
        Next::Installer(file) => open_installer(&file, true)?,
        Next::Restart(program) => {
            std::process::Command::new(program).spawn()?;
        }
        Next::ByHand => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_is_unknown_until_the_first_bytes() {
        let run = Run::default();
        assert_eq!(run.fraction(), None);
        run.set(0.5);
        assert_eq!(run.fraction(), Some(0.5));
        run.set(7.0);
        assert_eq!(run.fraction(), Some(1.0));
    }

    #[test]
    fn an_appimage_is_exchanged_and_the_old_one_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let (new, image) = (dir.path().join("new"), dir.path().join("Ferrosky.AppImage"));
        std::fs::write(&new, "two").unwrap();
        std::fs::write(&image, "one").unwrap();
        replace(&new, &image).unwrap();
        assert_eq!(std::fs::read(&image).unwrap(), b"two");
        let previous = dir.path().join("Ferrosky.AppImage.previous");
        assert_eq!(std::fs::read(previous).unwrap(), b"one");
        assert!(!new.exists());
        // A release that has the name of the running file is already in its place.
        replace(&image, &image).unwrap();
        assert_eq!(std::fs::read(&image).unwrap(), b"two");
    }

    #[test]
    fn a_package_without_a_source_is_refused() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let result = runtime.block_on(prepare(
            Installation::Msi,
            Version::new(99, 0, 0),
            &Run::default(),
        ));
        assert_eq!(result.unwrap_err().reason(), "update-no-source");
    }
}
