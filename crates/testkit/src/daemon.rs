// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Launch and shut down the real simulator-backed daemon in an isolated test root.

use anyhow::{Context, bail, ensure};
use ferrosky_app::{paths::Roots, tokens::TokenStore};
use ferrosky_proto::{HealthDto, Scope};
use reqwest::{StatusCode, Url};
use serde_json::Value;
use std::fmt::Write as _;
use std::io::Write as _;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::OnceCell;

const STARTUP_TIMEOUT: Duration = Duration::from_secs(15);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);
static BINARY: OnceCell<PathBuf> = OnceCell::const_new();

/// Resolve the executable from `FERROSKYD_BIN`, or build the workspace binary once per test
/// executable. Uses Cargo's artifact message to support a custom target directory and layouts.
pub async fn binary() -> anyhow::Result<&'static Path> {
    let path = BINARY.get_or_try_init(find_binary).await?;
    Ok(path.as_path())
}

/// Cargo for a build inside a test. `cargo test` describes the test's package in the environment;
/// build scripts watch some of these variables, so passing them on rebuilds their crates, and
/// everything above them, in this build and again in the next one outside.
#[must_use]
pub fn cargo() -> Command {
    let mut command = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    for (name, _) in std::env::vars_os() {
        if name.to_str().is_some_and(|name| {
            [
                "CARGO_PKG_",
                "CARGO_MANIFEST_",
                "CARGO_BIN_",
                "CARGO_CRATE_",
            ]
            .iter()
            .any(|own| name.starts_with(own))
                || name == "CARGO_PRIMARY_PACKAGE"
        }) {
            command.env_remove(name);
        }
    }
    command
}

async fn find_binary() -> anyhow::Result<PathBuf> {
    if let Some(path) = std::env::var_os("FERROSKYD_BIN") {
        return tokio::fs::canonicalize(&path)
            .await
            .context("resolving FERROSKYD_BIN");
    }
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let output = cargo()
        .current_dir(workspace)
        .args([
            "build",
            "-p",
            "ferroskyd",
            "--locked",
            "--message-format=json-render-diagnostics",
        ])
        .kill_on_drop(true)
        .output()
        .await
        .context("building the ferroskyd test executable")?;
    ensure!(
        output.status.success(),
        "building ferroskyd failed with {}:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr),
    );
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find_map(|event| {
            if event["reason"] == "compiler-artifact" && event["target"]["name"] == "ferroskyd" {
                event["executable"].as_str().map(PathBuf::from)
            } else {
                None
            }
        })
        .context("Cargo did not report a ferroskyd executable")
}

/// A daemon command scoped to the supplied data root and instance.
#[must_use]
pub fn command(executable: &Path, root: &Path, instance: &str) -> Command {
    let mut command = Command::new(executable);
    command
        .arg("--data-dir")
        .arg(root)
        .args(["--instance", instance])
        .env("RUST_LOG", "warn")
        .kill_on_drop(true);
    command
}

/// Startup settings. Only the specified local test interfaces accept connections.
pub struct SpawnOptions {
    /// Register simulator devices (with small sensors for test runs).
    pub sim: bool,
    /// Width and height of the simulated camera.
    pub sim_sensor: (u32, u32),
    /// Configured bind addresses in the order reported by `Daemon::listeners`.
    pub bind: Vec<IpAddr>,
    /// Override the daemon's port; `Some(0)` selects an OS-assigned port per listener.
    pub port: Option<u16>,
    /// Additional deployment sections appended to the instance's test configuration.
    pub deployment: Option<String>,
    /// Extra tokens created in the token store before the daemon starts, as `(name, scope)`;
    /// the plaintext values appear in [`Daemon::seeded_tokens`].
    pub seed_tokens: Vec<(String, Scope)>,
}

impl Default for SpawnOptions {
    fn default() -> Self {
        Self {
            sim: true,
            sim_sensor: (320, 240),
            bind: vec![Ipv4Addr::LOCALHOST.into()],
            port: None,
            deployment: None,
            seed_tokens: Vec::new(),
        }
    }
}

/// A running daemon and its test credentials. The child is killed if the handle is dropped.
pub struct Daemon {
    /// HTTP listener addresses reported at startup.
    pub listeners: Vec<SocketAddr>,
    /// Credentials with admin access.
    pub admin_token: String,
    /// Credentials with read access.
    pub read_token: String,
    /// Instance data directory under the supplied root.
    pub data_dir: PathBuf,
    /// Image output directory for this instance.
    pub images_dir: PathBuf,
    /// Plaintext of the tokens requested through [`SpawnOptions::seed_tokens`].
    pub seeded_tokens: Vec<(String, String)>,
    base_url: Url,
    child: Child,
}

struct Prepared {
    admin_token: String,
    read_token: String,
    seeded_tokens: Vec<(String, String)>,
}

fn prepare(root: &Path, instance: &str, options: &SpawnOptions) -> anyhow::Result<Prepared> {
    let paths = Roots::under(root).paths(instance);
    paths.ensure_dirs()?;
    // Omit the [api] section to let the daemon use its persisted port slot by default.
    let bind: Vec<String> = options
        .bind
        .iter()
        .map(|addr| format!("\"{addr}\""))
        .collect();
    let mut config = format!(
        "[security]\nbind = [{}]\ntrust_loopback = false\n",
        bind.join(", "),
    );
    if options.sim {
        let (width, height) = options.sim_sensor;
        let _ = write!(config, "[sim.camera]\nwidth = {width}\nheight = {height}\n");
    }
    if let Some(deployment) = &options.deployment {
        config.push('\n');
        config.push_str(deployment);
    }
    std::fs::File::create_new(&paths.config_file)
        .context("creating the configuration for a fresh test instance")?
        .write_all(config.as_bytes())?;

    // Seed test tokens before the daemon loads the store, so requests use the real verifier.
    let (tokens, first_admin) = TokenStore::open(&paths.tokens_file)?;
    let admin_token = first_admin.context("test instance already has a token store")?;
    let read_token = tokens.create("e2e-reader", Scope::Read, None)?;
    let mut seeded_tokens = Vec::new();
    for (name, scope) in &options.seed_tokens {
        seeded_tokens.push((name.clone(), tokens.create(name, *scope, None)?));
    }
    Ok(Prepared {
        admin_token,
        read_token,
        seeded_tokens,
    })
}

async fn listeners(
    child: &mut Child,
    instance: &str,
    expected: usize,
) -> anyhow::Result<Vec<SocketAddr>> {
    let stdout = child
        .stdout
        .take()
        .context("ferroskyd stdout unavailable")?;
    let mut output = BufReader::new(stdout).lines();
    let prefix = format!("ferroskyd: instance {instance} listening on http://");
    let mut addresses = Vec::with_capacity(expected);
    while let Some(line) = output.next_line().await? {
        if let Some(addr) = line.strip_prefix(&prefix) {
            addresses.push(addr.parse()?);
            if addresses.len() == expected {
                // Keep the child's stdout pipe open after consuming the readiness messages.
                tokio::spawn(async move { while let Ok(Some(_)) = output.next_line().await {} });
                return Ok(addresses);
            }
        }
    }
    bail!(
        "ferroskyd exited before opening its listeners ({})",
        child.wait().await?
    );
}

fn local_http() -> anyhow::Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(3))
        .build()?)
}

/// Start a fresh instance and wait for its HTTP health endpoint to respond.
pub async fn spawn(
    executable: &Path,
    root: &Path,
    instance: &str,
    options: SpawnOptions,
) -> anyhow::Result<Daemon> {
    ferrosky_app::instance::validate_name(instance).map_err(anyhow::Error::msg)?;
    ensure!(!options.bind.is_empty(), "a test daemon needs a listener");
    let expected = options.bind.len();
    let port = options.port;
    let sim = options.sim;
    let prepared = tokio::task::spawn_blocking({
        let root = root.to_owned();
        let instance = instance.to_owned();
        move || prepare(&root, &instance, &options)
    })
    .await??;

    launch(
        executable,
        root,
        instance,
        port,
        sim,
        expected,
        prepared.admin_token,
        prepared.read_token,
        prepared.seeded_tokens,
    )
    .await
}

/// Start the child process of a prepared instance and wait until its health route answers.
#[allow(clippy::too_many_arguments)]
async fn launch(
    executable: &Path,
    root: &Path,
    instance: &str,
    port: Option<u16>,
    sim: bool,
    expected: usize,
    admin_token: String,
    read_token: String,
    seeded_tokens: Vec<(String, String)>,
) -> anyhow::Result<Daemon> {
    let paths = Roots::under(root).paths(instance);
    let mut cmd = command(executable, root, instance);
    if let Some(port) = port {
        cmd.args(["--port", &port.to_string()]);
    }
    if sim {
        cmd.arg("--sim");
    }
    let mut child = cmd
        .stdout(Stdio::piped())
        .spawn()
        .context("starting ferroskyd")?;
    let listeners =
        tokio::time::timeout(STARTUP_TIMEOUT, listeners(&mut child, instance, expected))
            .await
            .context("waiting for ferroskyd listeners")??;
    let base_url = Url::parse(&format!("http://{}/", listeners[0]))?;
    let daemon = Daemon {
        base_url,
        child,
        listeners,
        admin_token,
        read_token,
        data_dir: paths.data,
        images_dir: paths.images,
        seeded_tokens,
    };
    // A loaded machine (many test daemons starting at once on a small CI runner) can take
    // longer than one request timeout to answer, so ask again until the startup deadline.
    let url = daemon.base_url().join("api/v1/system/health")?;
    let http = local_http()?;
    let deadline = tokio::time::Instant::now() + STARTUP_TIMEOUT;
    let health: HealthDto = loop {
        let answer = async { http.get(url.clone()).send().await?.error_for_status() };
        match answer.await {
            Ok(response) => break response.json().await?,
            Err(error) if tokio::time::Instant::now() >= deadline => return Err(error.into()),
            Err(_) => tokio::time::sleep(Duration::from_millis(200)).await,
        }
    };
    ensure!(
        health.status == "ok",
        "unexpected health status: {}",
        health.status
    );
    Ok(daemon)
}

/// Start an instance whose root, configuration and tokens already exist, as after
/// [`Daemon::kill`]. Pass the earlier port to come back on the same address.
pub async fn respawn(
    executable: &Path,
    root: &Path,
    instance: &str,
    port: u16,
    sim: bool,
    admin_token: String,
    read_token: String,
) -> anyhow::Result<Daemon> {
    ferrosky_app::instance::validate_name(instance).map_err(anyhow::Error::msg)?;
    launch(
        executable,
        root,
        instance,
        Some(port),
        sim,
        1,
        admin_token,
        read_token,
        Vec::new(),
    )
    .await
}

impl Daemon {
    /// Kill the process without a graceful shutdown and wait for it to exit.
    pub async fn kill(&mut self) -> anyhow::Result<()> {
        self.child.kill().await.context("killing ferroskyd")
    }

    /// Root URL of the first listener.
    #[must_use]
    pub fn base_url(&self) -> &Url {
        &self.base_url
    }

    /// Request graceful shutdown and require a successful process exit within five seconds.
    pub async fn shutdown(mut self) -> anyhow::Result<()> {
        tokio::time::timeout(SHUTDOWN_TIMEOUT, async {
            let response = local_http()?
                .post(self.base_url().join("api/v1/system/shutdown")?)
                .bearer_auth(&self.admin_token)
                .send()
                .await?;
            ensure!(
                response.status() == StatusCode::ACCEPTED,
                "shutdown returned {}",
                response.status()
            );
            let status = self.child.wait().await?;
            ensure!(status.success(), "ferroskyd exited with {status}");
            Ok(())
        })
        .await
        .context("waiting for daemon shutdown")?
    }
}
