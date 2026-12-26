// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The switch of the optional web interface: whether the daemon serves the browser client, and
//! whether a daemon that only listens on this computer also opens its port to the network.
//!
//! The switch is off until an admin turns it on, except when `[api] staticDir` names a client
//! or the person who installed Ferrosky asked for it ([`crate::setup`]).
//! It is kept in `<data>/web.json`. The API crate serves the files and owns the listeners; it
//! follows [`WebInterface::watch`] and reports what it did with [`WebInterface::report`].

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::watch;

/// The stored choice.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct WebSettings {
    /// Serve the web client.
    pub enabled: bool,
    /// Also listen on this computer's network addresses when the daemon is bound to loopback.
    pub network: bool,
}

/// A choice with its revision, so that a reader can tell when the listeners have followed it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WebState {
    /// Counts the changes since the start.
    pub revision: u64,
    /// The choice.
    pub settings: WebSettings,
}

/// What the listeners did with the last choice.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WebReport {
    /// The revision this report answers.
    pub revision: u64,
    /// A listener task follows the switch.
    pub managed: bool,
    /// The network addresses opened for the web interface.
    pub addresses: Vec<SocketAddr>,
    /// Why an address could not be opened.
    pub error: Option<String>,
}

/// The switch of the web interface.
pub struct WebInterface {
    root: Option<PathBuf>,
    file: PathBuf,
    state: watch::Sender<WebState>,
    report: watch::Sender<WebReport>,
    saving: tokio::sync::Mutex<()>,
}

impl WebInterface {
    /// Read the stored choice. `configured` is `[api] staticDir`; without it the client
    /// installed with the program is used. `installer` is the answer given while installing:
    /// a client in this computer's network should reach it until someone chooses otherwise.
    #[must_use]
    pub fn open(configured: Option<&Path>, installer: bool, data: &Path) -> Self {
        let file = data.join("web.json");
        let fallback = WebSettings {
            enabled: configured.is_some() || installer,
            network: installer,
        };
        let settings = match std::fs::read(&file) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|error| {
                tracing::warn!(file = %file.display(), %error, "ignoring the web interface choice");
                fallback
            }),
            Err(_) => fallback,
        };
        Self {
            root: configured.map(Path::to_owned).or_else(installed),
            file,
            state: watch::Sender::new(WebState {
                revision: 0,
                settings,
            }),
            report: watch::Sender::default(),
            saving: tokio::sync::Mutex::new(()),
        }
    }

    /// The directory to serve, while the web interface is on.
    #[must_use]
    pub fn served(&self) -> Option<PathBuf> {
        self.settings().enabled.then(|| self.root.clone()).flatten()
    }

    /// The client files are there. Touches the disk.
    #[must_use]
    pub fn available(&self) -> bool {
        self.root
            .as_ref()
            .is_some_and(|root| root.join("index.html").is_file())
    }

    /// The current choice.
    #[must_use]
    pub fn settings(&self) -> WebSettings {
        self.state.borrow().settings
    }

    /// Follow the choice.
    #[must_use]
    pub fn watch(&self) -> watch::Receiver<WebState> {
        self.state.subscribe()
    }

    /// Store and apply a choice, then wait shortly until the listeners have followed.
    ///
    /// # Errors
    /// The choice could not be stored; nothing has changed then.
    pub async fn set(&self, settings: WebSettings) -> std::io::Result<()> {
        let revision = {
            let _saving = self.saving.lock().await;
            let file = self.file.clone();
            let bytes = serde_json::to_vec_pretty(&settings)?;
            tokio::task::spawn_blocking(move || crate::paths::atomic_write(&file, &bytes))
                .await
                .map_err(std::io::Error::other)??;
            let mut revision = 0;
            self.state.send_modify(|state| {
                state.settings = settings;
                state.revision += 1;
                revision = state.revision;
            });
            revision
        };
        let mut report = self.report.subscribe();
        if report.borrow().managed {
            let followed = report.wait_for(|report| report.revision >= revision);
            let _ = tokio::time::timeout(Duration::from_secs(5), followed).await;
        }
        Ok(())
    }

    /// Called by the listener task after it has followed a choice.
    pub fn report(&self, report: WebReport) {
        self.report.send_replace(report);
    }

    /// The last report of the listener task.
    #[must_use]
    pub fn last_report(&self) -> WebReport {
        self.report.borrow().clone()
    }
}

/// The client installed with the program: `web` beside it, the `share` directory of a Linux
/// package, or the resources of a macOS bundle. A debug build also takes `web/dist` of its
/// checkout.
fn installed() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let mut candidates = vec![
        dir.join("web"),
        dir.join("../share/ferrosky/web"),
        dir.join("../Resources/web"),
    ];
    if cfg!(windows) && dir.file_name().is_some_and(|name| name == "service") {
        // The Windows service runs a copy of the daemon one directory below the program.
        candidates.push(dir.join("../web"));
    }
    if cfg!(debug_assertions) {
        candidates.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web/dist"));
    }
    candidates
        .into_iter()
        .find(|dir| dir.join("index.html").is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_installer_answer_counts_until_someone_chooses() {
        let data = tempfile::tempdir().unwrap();
        let on = WebInterface::open(None, true, data.path()).settings();
        assert!(on.enabled && on.network);
        std::fs::write(data.path().join("web.json"), r#"{"enabled":false}"#).unwrap();
        assert!(
            !WebInterface::open(None, true, data.path())
                .settings()
                .enabled
        );
    }

    #[tokio::test]
    async fn is_off_until_chosen_and_remembers_the_choice() {
        let data = tempfile::tempdir().unwrap();
        let web = WebInterface::open(None, false, data.path());
        assert_eq!(web.settings(), WebSettings::default());
        assert_eq!(web.served(), None);

        let on = WebSettings {
            enabled: true,
            network: true,
        };
        web.set(on).await.unwrap();
        assert_eq!(web.settings(), on);
        assert_eq!(WebInterface::open(None, false, data.path()).settings(), on);
    }

    #[tokio::test]
    async fn a_configured_client_starts_on_and_can_be_switched_off() {
        let data = tempfile::tempdir().unwrap();
        let root = data.path().join("www");
        std::fs::create_dir(&root).unwrap();
        let web = WebInterface::open(Some(&root), false, data.path());
        assert!(!web.available());
        std::fs::write(root.join("index.html"), "x").unwrap();
        assert!(web.available());
        assert_eq!(web.served(), Some(root.clone()));
        web.set(WebSettings::default()).await.unwrap();
        assert_eq!(web.served(), None);
        let again = WebInterface::open(Some(&root), false, data.path());
        assert_eq!(again.served(), None);
    }

    #[test]
    fn a_damaged_file_falls_back_to_the_default() {
        let data = tempfile::tempdir().unwrap();
        std::fs::write(data.path().join("web.json"), "{").unwrap();
        let web = WebInterface::open(None, false, data.path());
        assert_eq!(web.settings(), WebSettings::default());
    }

    #[tokio::test]
    async fn a_change_waits_for_the_listeners() {
        let data = tempfile::tempdir().unwrap();
        let web = std::sync::Arc::new(WebInterface::open(None, false, data.path()));
        web.report(WebReport {
            managed: true,
            ..WebReport::default()
        });
        let mut choice = web.watch();
        let listeners = web.clone();
        let task = tokio::spawn(async move {
            choice.changed().await.unwrap();
            let state = *choice.borrow_and_update();
            listeners.report(WebReport {
                revision: state.revision,
                managed: true,
                addresses: vec![([192, 168, 0, 5], 7420).into()],
                error: None,
            });
        });
        web.set(WebSettings {
            enabled: true,
            network: true,
        })
        .await
        .unwrap();
        assert_eq!(web.last_report().addresses.len(), 1);
        task.await.unwrap();
    }
}
