// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Connection options shared by every command that talks to a running daemon.

use std::io::IsTerminal as _;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context as _, ensure};
use clap::Args;
use ferrosky_app::config::PathsConfig;
use ferrosky_app::instance;
use ferrosky_app::paths::Roots;
use ferrosky_client::{Client, ClientConfig, ClientError, Url};
use ferrosky_proto::{Job, JobState};

use crate::i18n::{Language, say};

/// Port of the `default` instance.
const DEFAULT_PORT: u16 = 7420;
const POLL: Duration = Duration::from_millis(500);

/// Address of a local instance by its registered port. Only `default` has one without an entry:
/// guessing it for another name would reach the wrong daemon.
pub(super) fn local_url(name: &str) -> anyhow::Result<String> {
    let roots = Roots::resolve(None, &PathsConfig::default(), false);
    let port = instance::port_for(name, &roots)
        .or_else(|| (name == "default").then_some(DEFAULT_PORT))
        .with_context(|| say!(Language::detect(), "cli-no-port", instance = name))?;
    Ok(format!("http://127.0.0.1:{port}"))
}

/// How to reach the daemon.
#[derive(Args, Debug)]
pub(super) struct Daemon {
    /// Daemon instance whose registered port is used.
    #[arg(long, default_value = "default", value_parser = super::instance_name, allow_hyphen_values = true)]
    pub instance: String,
    /// Daemon URL (overrides --instance), e.g. `http://astropi:7420`.
    #[arg(long, env = "FERROSKY_URL")]
    pub url: Option<String>,
    /// API token (not needed on the daemon's own host).
    #[arg(long, env = "FERROSKY_TOKEN", hide_env_values = true)]
    pub token: Option<String>,
    /// Additional PEM-encoded CA certificates for HTTPS.
    #[arg(long, value_name = "FILE")]
    pub ca: Option<PathBuf>,
}

impl Daemon {
    /// A client for the daemon and the URL it uses.
    pub fn client(&self) -> anyhow::Result<(Client, String)> {
        let url = match &self.url {
            Some(url) => url.clone(),
            None => local_url(&self.instance)?,
        };
        let mut config = ClientConfig::new(
            url.parse()
                .with_context(|| say!(Language::detect(), "cli-invalid-url", url = url))?,
        );
        if let Some(token) = self.token.as_deref().filter(|t| !t.trim().is_empty()) {
            config = config.with_token(token.trim());
        }
        let client = match &self.ca {
            Some(path) => {
                let pem =
                    std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
                Client::with_tls_root_certificates(config, reqwest::Client::builder(), &pem)?
            }
            None => Client::new(config)?,
        };
        Ok((client, url))
    }
}

/// The daemon that a command for its administrator talks to: the given URL, else the user's own
/// instance or the system service of that name.
#[derive(Args, Debug)]
pub(super) struct Host {
    /// Running local instance whose registered port is used.
    #[arg(long, default_value = "default", value_parser = super::instance_name, allow_hyphen_values = true)]
    pub instance: String,
    /// Daemon root URL, overriding the local instance.
    #[arg(long, env = "FERROSKY_URL")]
    pub url: Option<Url>,
    /// API token with the admin scope.
    #[arg(long, env = "FERROSKY_TOKEN", hide_env_values = true)]
    pub token: Option<String>,
    /// Additional PEM-encoded CA certificates for HTTPS.
    #[arg(long, value_name = "FILE")]
    pub ca: Option<PathBuf>,
}

/// No local daemon answered.
#[derive(Debug)]
pub(super) struct NotRunning;

impl std::fmt::Display for NotRunning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("no local daemon answered")
    }
}

impl Host {
    /// Daemon URLs to try: the explicit URL, or the user's own instance and then an
    /// installed system service of that name, as the desktop GUI resolves them.
    fn base_urls(&self) -> anyhow::Result<Vec<Url>> {
        if let Some(url) = &self.url {
            ensure!(
                matches!(url.scheme(), "http" | "https")
                    && url.has_host()
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.query().is_none()
                    && url.fragment().is_none(),
                say!(Language::detect(), "cli-url-not-allowed")
            );
            return Ok(vec![url.clone()]);
        }
        let mut addresses = ferrosky_app::desktop::local_addresses(&self.instance, None)
            .map_err(anyhow::Error::msg)?;
        if addresses.is_empty() && self.instance == "default" {
            addresses.push(format!("http://127.0.0.1:{DEFAULT_PORT}"));
        }
        ensure!(
            !addresses.is_empty(),
            say!(Language::detect(), "cli-no-port", instance = self.instance)
        );
        addresses
            .iter()
            .map(|address| Ok(address.parse()?))
            .collect()
    }

    fn client(&self, base: Url) -> anyhow::Result<Client> {
        let mut config = ClientConfig::new(base);
        if let Some(token) = self
            .token
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
        {
            config = config.with_token(token);
        }
        let builder = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none());
        if let Some(path) = &self.ca {
            let pem = std::fs::read(path).with_context(|| {
                say!(Language::detect(), "cli-reading-ca", path = path.display())
            })?;
            Ok(Client::with_tls_root_certificates(config, builder, &pem)?)
        } else {
            Ok(Client::with_http_builder(config, builder)?)
        }
    }

    /// The first daemon that answers.
    pub async fn connect(&self) -> anyhow::Result<(Client, Url)> {
        let mut unreachable = None;
        for base in self.base_urls()? {
            let client = self.client(base.clone())?;
            match client.system_principal().await {
                Ok(_) => return Ok((client, base)),
                // Nothing listens there; try the next local candidate.
                Err(ClientError::Http(error)) if error.is_connect() && self.url.is_none() => {
                    unreachable = Some(anyhow::anyhow!("{base}: {error}"));
                }
                Err(error) => {
                    return Err(error)
                        .with_context(|| say!(Language::detect(), "cli-asking", url = base));
                }
            }
        }
        Err(unreachable
            .unwrap_or_else(|| anyhow::anyhow!("no daemon address"))
            .context(NotRunning))
    }
}

/// Runs one command's future on a fresh runtime.
pub(super) fn block_on<T>(future: impl Future<Output = anyhow::Result<T>>) -> anyhow::Result<T> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(future)
}

/// Follow a job to its end and print changes of `line` on stderr. Ctrl+C cancels the job;
/// a `limit` that runs out leaves it running.
pub(super) async fn follow(
    client: &Client,
    mut job: Job,
    limit: Option<Duration>,
    line: impl Fn(&Job) -> String,
) -> anyhow::Result<Job> {
    let terminal = std::io::stderr().is_terminal();
    let language = Language::detect();
    let started = Instant::now();
    let mut last = String::new();
    let mut cancelled = false;
    loop {
        let text = line(&job);
        if text != last {
            if terminal {
                eprint!("\r{text:<72}");
            } else {
                eprintln!("{text}");
            }
            last = text;
        }
        if job.state.is_terminal() {
            if terminal {
                eprintln!();
            }
            return Ok(job);
        }
        if limit.is_some_and(|limit| started.elapsed() >= limit) {
            anyhow::bail!(say!(language, "cli-job-still-running", job = job.id));
        }
        job = tokio::select! {
            result = tokio::signal::ctrl_c(), if !cancelled => {
                result?;
                eprintln!("\n{}", say!(language, "cli-job-cancelling"));
                cancelled = true;
                client.cancel_job(job.id).await?
            }
            () = tokio::time::sleep(POLL) => client.job(job.id).await?,
        };
    }
}

/// The error of a job that did not succeed.
pub(super) fn succeeded(job: &Job) -> anyhow::Result<()> {
    let language = Language::detect();
    match job.state {
        JobState::Succeeded => Ok(()),
        JobState::Cancelled => {
            anyhow::bail!(say!(language, "cli-job-cancelled", job = job.id))
        }
        _ => {
            let reason = job.error.as_ref().map_or_else(
                || say!(language, "cli-job-unknown-error"),
                |problem| language.problem(problem),
            );
            anyhow::bail!(say!(
                language,
                "cli-job-failed",
                job = job.id,
                reason = reason
            ))
        }
    }
}

/// A job state as a word.
pub(super) fn state_word(language: Language, state: JobState) -> String {
    match state {
        JobState::Queued => say!(language, "cli-state-queued"),
        JobState::Running => say!(language, "cli-state-running"),
        JobState::Succeeded => say!(language, "cli-state-succeeded"),
        JobState::Failed => say!(language, "cli-state-failed"),
        JobState::Cancelled => say!(language, "cli-state-cancelled"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_explicit_url_is_the_only_candidate() {
        let host = Host {
            instance: "default".into(),
            url: Some("https://rig.local:7420".parse().unwrap()),
            token: None,
            ca: None,
        };
        assert_eq!(
            host.base_urls().unwrap(),
            ["https://rig.local:7420".parse::<Url>().unwrap()]
        );
        let bad = Host {
            url: Some("https://user:pw@rig.local".parse().unwrap()),
            ..host
        };
        assert!(bad.base_urls().is_err());
    }

    #[test]
    fn an_unknown_instance_never_means_the_default_daemon() {
        let daemon = Daemon {
            instance: "no-such-instance".into(),
            url: None,
            token: None,
            ca: None,
        };
        assert!(daemon.client().is_err());
    }
}
