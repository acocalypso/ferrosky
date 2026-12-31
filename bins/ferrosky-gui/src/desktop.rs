// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Attach to an existing local daemon or start the bundled desktop daemon.

use ferrosky_app::config::{self, PathsConfig};
use ferrosky_app::desktop::{self, DesktopEndpoint, DesktopFiles};
use ferrosky_app::instance::{self, DEFAULT_INSTANCE, EXIT_ALREADY_RUNNING};
use ferrosky_app::paths::Roots;
use ferrosky_client::{Client, ClientConfig};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::Duration;

const STARTUP: Duration = Duration::from_secs(20);
/// Time to connect. Where nothing listens, Windows would try for two seconds.
const CONNECT: Duration = Duration::from_millis(300);
/// Time for an answer. A slow or busy computer builds the description of the API for longer than
/// a moment, and a daemon that is missed here is started a second time.
const REQUEST: Duration = Duration::from_secs(3);
/// How long a daemon of this user may answer without having published its endpoint.
const OWN_ENDPOINT: Duration = Duration::from_secs(5);

/// The lease is held for as long as this GUI uses its bundled daemon.
pub(super) struct LocalConnection {
    pub(super) address: String,
    pub(super) config_file: Option<PathBuf>,
    pub(super) token: String,
    pub(super) lease: Option<File>,
    /// An installed service that rejects requests without a token.
    pub(super) requires_credentials: bool,
}

struct Plan {
    config_file: PathBuf,
    instance: String,
    runtime: PathBuf,
    data_dir: Option<PathBuf>,
    desktop: DesktopFiles,
    candidates: Vec<String>,
}

impl Plan {
    fn read(data_dir: Option<PathBuf>) -> Result<Self, String> {
        let instance =
            std::env::var("FERROSKY_INSTANCE").unwrap_or_else(|_| DEFAULT_INSTANCE.into());
        instance::validate_name(&instance)?;
        let user = Roots::resolve(data_dir.as_deref(), &PathsConfig::default(), false);
        let config_file = user.paths(&instance).config_file;
        let config = config::load(Some(&config_file)).map_err(|error| error.to_string())?;
        let paths = Roots::resolve(data_dir.as_deref(), &config.paths, false).paths(&instance);
        let candidates = desktop::local_addresses(&instance, data_dir.as_deref())?;
        // A temporary test rig must never attach to a user's live workstation.
        // The service discovery test supplies its own explicit loopback port.
        #[cfg(test)]
        let candidates = if data_dir.is_some() {
            candidates
                .into_iter()
                .filter(|address| {
                    config
                        .api
                        .explicit_port()
                        .is_some_and(|port| address == &format!("http://127.0.0.1:{port}"))
                })
                .collect()
        } else {
            candidates
        };
        Ok(Self {
            instance,
            runtime: paths.runtime,
            data_dir,
            desktop: DesktopFiles::from_config(&config_file).map_err(|error| error.to_string())?,
            config_file,
            candidates,
        })
    }

    fn inspect(&self) -> Result<Option<DesktopEndpoint>, String> {
        let Some(pid) = instance::running_pid(&self.runtime).map_err(|error| error.to_string())?
        else {
            return Ok(None);
        };
        let endpoint = self.desktop.endpoint().map_err(|error| error.to_string())?;
        Ok(endpoint.filter(|endpoint| endpoint.pid == pid))
    }

    fn spawn(
        &self,
        simulate: bool,
        executable: Option<PathBuf>,
    ) -> Result<tokio::process::Child, String> {
        let installed = executable.is_none();
        let executable = match executable {
            Some(executable) => executable,
            None => bundled_daemon()?,
        };
        let mut daemon = tokio::process::Command::new(&executable);
        daemon.args(["--desktop", "--instance", &self.instance]);
        // Keep the normal workstation address stable for paired mobile clients.
        if simulate || self.data_dir.is_some() || self.instance != DEFAULT_INSTANCE {
            daemon.args(["--port", "0"]);
        }
        if let Some(dir) = &self.data_dir {
            daemon.arg("--data-dir").arg(dir);
        }
        if simulate {
            daemon.arg("--sim");
        }
        if installed && let Ok(gui) = std::env::current_exe() {
            daemon.env("FERROSKY_DESKTOP_GUI", gui);
        }
        daemon
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        #[cfg(windows)]
        daemon.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        #[cfg(unix)]
        daemon.process_group(0);
        daemon
            .spawn()
            .map_err(|error| format!("Could not start {} ({error})", executable.display()))
    }
}

fn transport() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .no_proxy()
        .connect_timeout(CONNECT)
        .redirect(reqwest::redirect::Policy::none())
}

fn client(address: &str, token: Option<&str>) -> Option<Client> {
    let mut config = ClientConfig::new(address.parse().ok()?);
    config.timeout = REQUEST;
    config.token = token.map(str::to_owned);
    Client::with_http_builder(config, transport()).ok()
}

/// How an installed service on a loopback candidate address answers.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Installed {
    /// Not a Ferrosky daemon, or nothing listens.
    Absent,
    /// A Ferrosky daemon that answers without a token.
    Open,
    /// A Ferrosky daemon that requires a token.
    Protected,
}

async fn installed_daemon(address: &str) -> Installed {
    let Some(client) = client(address, None) else {
        return Installed::Absent;
    };
    if let Ok(info) = client.system_info().await {
        return if info.product == "Ferrosky" {
            Installed::Open
        } else {
            Installed::Absent
        };
    }
    // A configured service can require authentication even for system info.
    let Ok(http) = transport().timeout(REQUEST).build() else {
        return Installed::Absent;
    };
    let Ok(response) = http
        .get(format!("{address}/api/v1/openapi.json"))
        .send()
        .await
    else {
        return Installed::Absent;
    };
    if response
        .json::<serde_json::Value>()
        .await
        .is_ok_and(|doc| doc["info"]["title"] == "Ferrosky API")
    {
        Installed::Protected
    } else {
        Installed::Absent
    }
}

fn daemon_name() -> &'static str {
    if cfg!(windows) {
        "ferroskyd.exe"
    } else {
        "ferroskyd"
    }
}

/// The daemon shipped next to this GUI. Inside an `AppImage` the sibling lives on a mount that
/// disappears when the GUI exits, while the daemon may keep running a capture; run a
/// versioned copy from the user cache instead.
fn bundled_daemon() -> Result<PathBuf, String> {
    let sibling = std::env::current_exe()
        .map_err(|error| error.to_string())?
        .with_file_name(daemon_name());
    let appimage = std::env::var_os("APPIMAGE").filter(|value| !value.is_empty());
    match daemon_location(&sibling, appimage.is_some(), cache_dir().as_deref()) {
        DaemonLocation::Sibling => Ok(sibling),
        DaemonLocation::Copy(target) => {
            copy_bundle(&sibling, &target).map_err(|error| {
                format!(
                    "Could not copy the daemon to {} ({error})",
                    target.display()
                )
            })?;
            Ok(target)
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum DaemonLocation {
    Sibling,
    Copy(PathBuf),
}

fn daemon_location(sibling: &Path, appimage: bool, cache: Option<&Path>) -> DaemonLocation {
    match cache.filter(|_| appimage) {
        Some(cache) if cache.is_absolute() && !sibling.starts_with(cache) => DaemonLocation::Copy(
            cache
                .join("ferrosky")
                .join("appimage")
                .join(env!("CARGO_PKG_VERSION"))
                .join(daemon_name()),
        ),
        _ => DaemonLocation::Sibling,
    }
}

fn cache_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .map(|home| home.join(".cache"))
        })
}

/// Keep the catalogue accessible after the `AppImage` mount disappears.
fn copy_bundle(source: &Path, target: &Path) -> std::io::Result<()> {
    let packs = source.with_file_name("ferrosky-catalog");
    let destination = target.with_file_name("ferrosky-catalog");
    if packs.try_exists()? {
        for entry in std::fs::read_dir(packs)? {
            let entry = entry?;
            if entry.file_type()?.is_file() {
                copy_asset(&entry.path(), &destination.join(entry.file_name()), false)?;
            }
        }
    }
    copy_asset(source, target, true)
}

/// Copy the daemon unless an identical-size copy of this version is already present.
fn copy_asset(source: &Path, target: &Path, executable: bool) -> std::io::Result<()> {
    let size = std::fs::metadata(source)?.len();
    if std::fs::symlink_metadata(target)
        .is_ok_and(|existing| existing.is_file() && existing.len() == size)
    {
        return Ok(());
    }
    let parent = target
        .parent()
        .ok_or_else(|| std::io::Error::other("daemon copy has no directory"))?;
    std::fs::create_dir_all(parent)?;
    let part = target.with_added_extension("part");
    std::fs::copy(source, &part)?;
    #[cfg(not(unix))]
    let _ = executable;
    #[cfg(unix)]
    if executable {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&part, std::fs::Permissions::from_mode(0o755))?;
    }
    std::fs::rename(&part, target)
}

async fn running(plan: &std::sync::Arc<Plan>) -> Result<Option<u32>, String> {
    let runtime = plan.runtime.clone();
    tokio::task::spawn_blocking(move || instance::running_pid(&runtime))
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())
}

/// Whether the desktop daemon of this user still runs (blocking).
pub(super) fn daemon_runs(data_dir: Option<PathBuf>) -> Result<bool, String> {
    Plan::read(data_dir)?.inspect().map(|found| found.is_some())
}

/// Perform the local rendezvous on the application runtime, leaving the window responsive.
pub(super) async fn connect(
    data_dir: Option<PathBuf>,
    simulate: bool,
) -> Result<LocalConnection, String> {
    // Development override only; release builds always use the bundled daemon.
    let executable = if cfg!(debug_assertions) {
        std::env::var_os("FERROSKYD_BIN").map(PathBuf::from)
    } else {
        None
    };
    connect_with(data_dir, simulate, executable).await
}

pub(super) async fn connect_with(
    data_dir: Option<PathBuf>,
    simulate: bool,
    executable: Option<PathBuf>,
) -> Result<LocalConnection, String> {
    let plan = std::sync::Arc::new(
        tokio::task::spawn_blocking(move || Plan::read(data_dir))
            .await
            .map_err(|error| error.to_string())??,
    );
    let deadline = tokio::time::Instant::now() + STARTUP;
    let mut lease = None;
    let mut launched = None;
    let mut looked_for_service = false;
    let patience = tokio::time::Instant::now();
    let mut respawned = false;
    loop {
        if lease.is_none() {
            let files = plan.desktop.clone();
            lease = tokio::task::spawn_blocking(move || files.try_lease())
                .await
                .map_err(|error| error.to_string())?
                .map_err(|error| error.to_string())?;
        }
        if lease.is_some() {
            let p = plan.clone();
            if let Some(endpoint) = tokio::task::spawn_blocking(move || p.inspect())
                .await
                .map_err(|error| error.to_string())??
            {
                let address = format!("http://{}", endpoint.address);
                if let Some(client) = client(&address, Some(&endpoint.token))
                    && client
                        .system_info()
                        .await
                        .is_ok_and(|info| info.instance.id == endpoint.instance_id)
                {
                    return Ok(LocalConnection {
                        address,
                        config_file: Some(plan.config_file.clone()),
                        token: endpoint.token,
                        lease,
                        requires_credentials: false,
                    });
                }
            }
            if !looked_for_service {
                // A daemon of this user that starts again answers before its endpoint is
                // published. It is no other service, so give the endpoint time to appear.
                let own = running(&plan).await?.is_some();
                let mut found = None;
                for address in &plan.candidates {
                    let state = installed_daemon(address).await;
                    if state != Installed::Absent {
                        found = Some((address, state));
                        break;
                    }
                }
                let own = own || running(&plan).await?.is_some();
                match found {
                    Some(_) if own && patience.elapsed() < OWN_ENDPOINT => {}
                    Some((address, state)) => {
                        return Ok(LocalConnection {
                            address: address.clone(),
                            config_file: None,
                            token: String::new(),
                            lease: None,
                            requires_credentials: state == Installed::Protected,
                        });
                    }
                    None => {
                        looked_for_service = true;
                        if !own {
                            launched = Some(plan.spawn(simulate, executable.clone())?);
                        }
                    }
                }
            }
        }
        if let Some(child) = &mut launched
            && let Some(status) = child.try_wait().map_err(|error| error.to_string())?
        {
            launched = None;
            if status.code() != Some(EXIT_ALREADY_RUNNING) {
                return Err(format!(
                    "The local daemon exited while starting ({status}). Check the daemon log."
                ));
            }
            // Another daemon held the instance. If it has gone again in the meantime,
            // start ours once more instead of waiting for an endpoint that never appears.
            if !respawned && running(&plan).await?.is_none() {
                respawned = true;
                launched = Some(plan.spawn(simulate, executable.clone())?);
            }
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(format!(
                "The local daemon did not become ready in {} seconds.",
                STARTUP.as_secs()
            ));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrosky_proto::{CaptureRequest, DeviceKindDto, JobState};

    #[tokio::test]
    async fn desktop_attaches_to_an_existing_daemon_even_when_it_requires_a_token() {
        use ferrosky_testkit::daemon::{self, SpawnOptions};

        let server_root = tempfile::tempdir().unwrap();
        let gui_root = tempfile::tempdir().unwrap();
        let server = daemon::spawn(
            daemon::binary().await.unwrap(),
            server_root.path(),
            "desktop-service-test",
            SpawnOptions {
                port: Some(0),
                ..SpawnOptions::default()
            },
        )
        .await
        .unwrap();
        let gui_config = gui_root.path().join(DEFAULT_INSTANCE);
        std::fs::create_dir(&gui_config).unwrap();
        let port = server.base_url().port().unwrap();
        std::fs::write(
            gui_config.join("ferroskyd.toml"),
            format!("[api]\nport={port}\n"),
        )
        .unwrap();
        let connection = connect_with(
            Some(gui_root.path().to_owned()),
            false,
            Some(PathBuf::from("nonexistent-daemon")),
        )
        .await
        .unwrap();
        assert_eq!(
            connection.address,
            server.base_url().as_str().trim_end_matches('/')
        );
        assert!(connection.lease.is_none());
        assert_eq!(connection.token.len(), 0);
        drop(connection);
        let rpc = client(server.base_url().as_str(), Some(&server.admin_token)).unwrap();
        rpc.system_info()
            .await
            .expect("the independently managed daemon is still running");
        server.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn desktop_reattaches_to_an_active_capture_and_stops_when_idle() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let rig = root.join(DEFAULT_INSTANCE);
        std::fs::create_dir(&rig).unwrap();
        let claims = serde_json::json!(root.join("claims"));
        std::fs::write(
            rig.join("ferroskyd.toml"),
            format!("[ascom]\nenabled=false\n[alpaca]\ndiscover=false\n[paths]\nclaim_runtime_dir={claims}\n[sim.camera]\nwidth=128\nheight=128\n"),
        ).unwrap();
        let binary = ferrosky_testkit::daemon::binary().await.unwrap().to_owned();
        let open = || connect_with(Some(root.to_owned()), true, Some(binary.clone()));
        let first = open().await.unwrap();
        assert!(first.lease.is_some());
        assert!(
            client(&first.address, None)
                .unwrap()
                .system_info()
                .await
                .is_err()
        );
        let rpc = client(&first.address, Some(&first.token)).unwrap();
        rpc.connect_and_wait(
            DeviceKindDto::Camera,
            Some("sim:camera"),
            Duration::from_secs(8),
        )
        .await
        .unwrap();
        let capture: CaptureRequest = serde_json::from_value(serde_json::json!({
            "exposureS": 2.0, "count": 2, "save": true
        }))
        .unwrap();
        let job = rpc.capture(&capture, None).await.unwrap();
        let address = first.address.clone();
        let instance = rpc.system_info().await.unwrap().instance.id;
        drop(first);
        tokio::time::sleep(Duration::from_millis(850)).await;
        let reopened = open().await.unwrap();
        assert_eq!(reopened.address, address);
        assert!(reopened.lease.is_some());
        assert_eq!(rpc.system_info().await.unwrap().instance.id, instance);
        let done = rpc.wait_job(job.id, Duration::from_secs(10)).await.unwrap();
        assert_eq!(done.state, JobState::Succeeded, "{:?}", done.error);
        assert!(
            rpc.system_info().await.is_ok(),
            "an open GUI retains the daemon"
        );
        drop(reopened);
        tokio::time::timeout(Duration::from_secs(10), async {
            while rig.join(".desktop/desktop-endpoint.json").exists() {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("idle desktop daemon shuts down");
        assert!(rpc.system_info().await.is_err());
    }

    fn isolated_rig(root: &Path) -> PathBuf {
        let rig = root.join(DEFAULT_INSTANCE);
        std::fs::create_dir(&rig).unwrap();
        let claims = serde_json::json!(root.join("claims"));
        std::fs::write(
            rig.join("ferroskyd.toml"),
            format!(
                "[ascom]
enabled=false
[alpaca]
discover=false
[paths]
claim_runtime_dir={claims}
"
            ),
        )
        .unwrap();
        rig
    }

    async fn wait_for_idle_exit(rig: &Path) {
        tokio::time::timeout(Duration::from_secs(15), async {
            while rig.join(".desktop/desktop-endpoint.json").exists() {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("idle desktop daemon shuts down");
    }

    #[tokio::test]
    async fn desktop_daemon_stays_up_while_a_sequence_waits_without_a_gui() {
        use ferrosky_sequencer::{Node, SequenceDoc};

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let rig = isolated_rig(root);
        let binary = ferrosky_testkit::daemon::binary().await.unwrap().to_owned();
        let first = connect_with(Some(root.to_owned()), false, Some(binary))
            .await
            .unwrap();
        let rpc = client(&first.address, Some(&first.token)).unwrap();
        let mut wait = Node::new("utility.wait");
        wait.params.insert("durationS".into(), serde_json::json!(4));
        let mut root_node = Node::new("container.sequential");
        root_node.items = vec![wait];
        rpc.sequencer_load(&SequenceDoc::new(root_node), None)
            .await
            .unwrap();
        let job = rpc.sequencer_start(true, None).await.unwrap();
        // Close the last GUI while the sequence sits in its wait instruction.
        drop(first);
        tokio::time::sleep(Duration::from_millis(2000)).await;
        assert!(
            rpc.system_info().await.is_ok(),
            "a waiting sequence keeps the daemon running"
        );
        let done = rpc.wait_job(job.id, Duration::from_secs(10)).await.unwrap();
        assert_eq!(done.state, JobState::Succeeded, "{:?}", done.error);
        wait_for_idle_exit(&rig).await;
        assert!(rpc.system_info().await.is_err());
    }

    #[tokio::test]
    async fn desktop_reconnects_after_a_daemon_restart() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let rig = isolated_rig(root);
        let binary = ferrosky_testkit::daemon::binary().await.unwrap().to_owned();
        let open = || connect_with(Some(root.to_owned()), false, Some(binary.clone()));
        let first = open().await.unwrap();
        let rpc = client(&first.address, Some(&first.token)).unwrap();
        let instance = rpc.system_info().await.unwrap().instance.id;
        rpc.system_restart().await.unwrap();
        // The GUI keeps its lease and runs the rendezvous again when its connection fails.
        let again = tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                if let Ok(connection) = open().await
                    && connection.token != first.token
                {
                    return connection;
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        })
        .await
        .expect("the restarted daemon becomes reachable");
        let restarted = client(&again.address, Some(&again.token)).unwrap();
        assert_eq!(restarted.system_info().await.unwrap().instance.id, instance);
        drop((first, again));
        wait_for_idle_exit(&rig).await;
    }

    #[tokio::test]
    async fn desktop_keeps_its_own_daemon_through_restarts_on_a_fixed_port() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let rig = isolated_rig(root);
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .and_then(|socket| socket.local_addr())
            .unwrap()
            .port();
        let file = rig.join("ferroskyd.toml");
        let config = std::fs::read_to_string(&file).unwrap();
        std::fs::write(&file, format!("[api]\nport={port}\n{config}")).unwrap();
        let plan = Plan::read(Some(root.to_owned())).unwrap();
        assert_eq!(plan.candidates, [format!("http://127.0.0.1:{port}")]);
        let binary = ferrosky_testkit::daemon::binary().await.unwrap().to_owned();
        // The usual address, as in an installation: no `--port 0` from a test directory.
        let lease = plan.desktop.try_lease().unwrap();
        let _daemon = tokio::process::Command::new(&binary)
            .args(["--desktop", "--data-dir"])
            .arg(root)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        tokio::time::timeout(Duration::from_secs(20), async {
            while plan.inspect().unwrap().is_none() {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("the daemon starts");
        let open = || connect_with(Some(root.to_owned()), false, Some(binary.clone()));
        let mut current = open().await.unwrap();
        for _ in 0..3 {
            assert!(current.address.ends_with(&format!(":{port}")));
            let rpc = client(&current.address, Some(&current.token)).unwrap();
            rpc.system_restart().await.unwrap();
            current = tokio::time::timeout(Duration::from_secs(30), async {
                loop {
                    if let Ok(next) = open().await
                        && next.token != current.token
                    {
                        return next;
                    }
                }
            })
            .await
            .expect("the restarted daemon becomes reachable");
            assert!(!current.requires_credentials, "taken for another service");
            assert!(current.lease.is_some());
        }
        drop((current, lease));
        wait_for_idle_exit(&rig).await;
    }

    #[test]
    fn appimage_daemon_runs_from_a_versioned_cache_copy() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        let sibling = dir.path().join("mount").join(daemon_name());
        assert_eq!(
            daemon_location(&sibling, false, Some(&cache)),
            DaemonLocation::Sibling
        );
        assert_eq!(
            daemon_location(&sibling, true, None),
            DaemonLocation::Sibling
        );
        assert_eq!(
            daemon_location(&sibling, true, Some(Path::new("relative"))),
            DaemonLocation::Sibling
        );
        let DaemonLocation::Copy(target) = daemon_location(&sibling, true, Some(&cache)) else {
            panic!("an AppImage copies the daemon");
        };
        assert_eq!(
            target,
            cache
                .join("ferrosky/appimage")
                .join(env!("CARGO_PKG_VERSION"))
                .join(daemon_name())
        );
        std::fs::create_dir_all(sibling.parent().unwrap()).unwrap();
        std::fs::write(&sibling, b"daemon-v1").unwrap();
        let packs = sibling.with_file_name("ferrosky-catalog");
        std::fs::create_dir(&packs).unwrap();
        std::fs::write(packs.join("dso.fskpack"), b"stars").unwrap();
        copy_bundle(&sibling, &target).unwrap();
        let cached = target
            .with_file_name("ferrosky-catalog")
            .join("dso.fskpack");
        assert_eq!(std::fs::read(cached).unwrap(), b"stars");
        assert_eq!(std::fs::read(&target).unwrap(), b"daemon-v1");
        std::fs::write(&sibling, b"daemon-build-2").unwrap();
        copy_bundle(&sibling, &target).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"daemon-build-2");
        assert!(!target.with_added_extension("part").exists());
    }
}
