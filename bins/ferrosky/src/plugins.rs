// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! `ferrosky plugin`: installed plugins, the catalogue, install, update, rollback and remove
//! jobs, enable, disable, start, stop and logs.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::Context as _;
use clap::{Args, Subcommand};
use ferrosky_client::{Client, PluginUpload};
use ferrosky_proto::{
    Job, PluginCatalogDto, PluginDto, PluginInstallRequest, PluginRunState, PluginTrustDto,
    PluginUpdateRequest,
};

use crate::daemon::{Daemon, block_on, follow, succeeded};
use crate::i18n::{Language, say};
use crate::plugin_author as author;

/// Longest wait for a plugin to start after install, update or rollback.
const START_WAIT: Duration = Duration::from_secs(10);
const START_POLL: Duration = Duration::from_millis(200);

#[derive(Subcommand)]
pub(super) enum PluginCommand {
    /// List the installed plugins.
    List(Daemon),
    /// Show one installed plugin: state, version, trust, permissions and extensions.
    Info {
        /// Plugin id.
        id: String,
        #[command(flatten)]
        daemon: Daemon,
    },
    /// Show the cached plugin catalogue.
    Catalog(Daemon),
    /// Install a plugin from the catalogue or from a signed archive (admin token).
    Install {
        #[command(flatten)]
        source: Source,
        /// Do not enable and start the plugin after installing.
        #[arg(long)]
        no_enable: bool,
        #[command(flatten)]
        approve: Approve,
        #[command(flatten)]
        daemon: Daemon,
    },
    /// Update a plugin from the catalogue or from a signed archive; the previous version is kept
    /// for `rollback` (admin token).
    Update {
        /// Plugin id.
        id: String,
        #[command(flatten)]
        source: UpdateSource,
        #[command(flatten)]
        approve: Approve,
        #[command(flatten)]
        daemon: Daemon,
    },
    /// Switch back to the kept previous version (admin token).
    Rollback {
        /// Plugin id.
        id: String,
        #[command(flatten)]
        daemon: Daemon,
    },
    /// Remove a plugin; its data and logs stay (admin token).
    Remove {
        /// Plugin id.
        id: String,
        #[command(flatten)]
        daemon: Daemon,
    },
    /// Enable a plugin (it starts with the daemon) and start it (admin token).
    Enable {
        /// Plugin id.
        id: String,
        #[command(flatten)]
        daemon: Daemon,
    },
    /// Disable a plugin and stop it (admin token).
    Disable {
        /// Plugin id.
        id: String,
        #[command(flatten)]
        daemon: Daemon,
    },
    /// Start a plugin without enabling it.
    Start {
        /// Plugin id.
        id: String,
        #[command(flatten)]
        daemon: Daemon,
    },
    /// Stop a plugin without disabling it.
    Stop {
        /// Plugin id.
        id: String,
        #[command(flatten)]
        daemon: Daemon,
    },
    /// Print the last lines of a plugin's log.
    Logs {
        /// Plugin id.
        id: String,
        /// Number of lines.
        #[arg(long, default_value_t = 200)]
        tail: usize,
        #[command(flatten)]
        daemon: Daemon,
    },
    /// For authors: create a new plugin project in Rust.
    New(author::New),
    /// For authors: put the built program, `plugin.toml` and the licence into a package.
    Pack(author::Pack),
    /// For authors: make the key pair that signs the packages.
    Keygen(author::Keygen),
    /// For authors: sign packages. The password of the key comes from
    /// `FERROSKY_PLUGIN_KEY_PASSWORD`.
    Sign(author::Sign),
    /// Check the signature and the content of packages.
    Verify(author::Verify),
    /// For authors: write the catalogue entry of a release.
    CatalogEntry(author::Entry),
    /// For catalogues: check the entries, and the packages that are new since `--base`.
    CatalogCheck(author::catalogue::Check),
    /// For catalogues: build and sign the index that Ferrosky downloads.
    CatalogIndex(author::catalogue::Index),
}

/// Where `install` takes the plugin from.
#[derive(Args)]
#[group(required = true, multiple = true)]
pub(super) struct Source {
    /// Catalogue id.
    #[arg(long, conflicts_with = "archive")]
    id: Option<String>,
    /// Catalogue version (default: the newest compatible release).
    #[arg(long, requires = "id")]
    version: Option<String>,
    /// Archive to upload (`.tar.gz` or `.zip`).
    #[arg(long, value_name = "FILE")]
    archive: Option<PathBuf>,
    /// The archive's minisign signature (default: `<archive>.minisig`).
    #[arg(long, value_name = "FILE", requires = "archive", conflicts_with = "id")]
    signature: Option<PathBuf>,
    /// The author's minisign public key, the line or the file with it (for a plugin that is not in
    /// the catalogue).
    #[arg(long, requires = "archive", conflicts_with = "id")]
    public_key: Option<String>,
}

/// Where `update` takes the new version from.
#[derive(Args)]
pub(super) struct UpdateSource {
    /// Catalogue version (default: the newest compatible release).
    #[arg(long, conflicts_with = "archive")]
    version: Option<String>,
    /// Archive to upload instead of a catalogue release.
    #[arg(long, value_name = "FILE")]
    archive: Option<PathBuf>,
    /// The archive's minisign signature (default: `<archive>.minisig`).
    #[arg(
        long,
        value_name = "FILE",
        requires = "archive",
        conflicts_with = "version"
    )]
    signature: Option<PathBuf>,
    /// The author's minisign public key, the line or the file with it (for a plugin that is not in
    /// the catalogue).
    #[arg(long, requires = "archive", conflicts_with = "version")]
    public_key: Option<String>,
}

/// How the permissions are approved.
#[derive(Args)]
pub(super) struct Approve {
    /// Grant every requested permission at once. Without it, the daemon asks with a prompt that a
    /// client (GUI or `POST /prompts/{id}/answer`) must answer.
    #[arg(long)]
    accept_permissions: bool,
}

fn read_upload(
    archive: &Path,
    signature: Option<&Path>,
    public_key: Option<&str>,
    enable: bool,
) -> anyhow::Result<PluginUpload> {
    let sig_path = signature.map_or_else(
        || {
            let mut p = archive.as_os_str().to_owned();
            p.push(".minisig");
            PathBuf::from(p)
        },
        Path::to_path_buf,
    );
    let bytes = std::fs::read(archive).with_context(|| format!("reading {}", archive.display()))?;
    let signature = std::fs::read_to_string(&sig_path)
        .with_context(|| format!("reading the signature {}", sig_path.display()))?;
    Ok(PluginUpload {
        file_name: archive
            .file_name()
            .map_or_default(|n| n.to_string_lossy().into_owned()),
        archive: bytes.into(),
        signature,
        public_key: public_key
            .map(super::plugin_author::public_key)
            .transpose()?,
        enable,
    })
}

impl PluginCommand {
    /// Commands for people who write plugins.
    pub(super) fn is_for_authors(&self) -> bool {
        matches!(
            self,
            Self::New(_)
                | Self::Pack(_)
                | Self::Keygen(_)
                | Self::Sign(_)
                | Self::Verify(_)
                | Self::CatalogEntry(_)
                | Self::CatalogCheck(_)
                | Self::CatalogIndex(_)
        )
    }
}

pub(super) fn run(command: &PluginCommand) -> anyhow::Result<String> {
    let language = Language::detect();
    match command {
        PluginCommand::List(daemon) => {
            let (client, url) = daemon.client()?;
            let list = block_on(async { Ok(client.list_plugins().await?) })
                .with_context(|| say!(language, "cli-plugin-listing", url = url))?;
            Ok(describe_list(language, &list.items))
        }
        PluginCommand::Info { id, daemon } => {
            let (client, url) = daemon.client()?;
            let p = block_on(async { Ok(client.plugin(id).await?) })
                .with_context(|| say!(language, "cli-plugin-reading", id = id, url = url))?;
            Ok(describe(language, &p))
        }
        PluginCommand::Catalog(daemon) => {
            let (client, url) = daemon.client()?;
            let c = block_on(async { Ok(client.plugin_catalog(false).await?) })
                .with_context(|| say!(language, "cli-plugin-reading-catalogue", url = url))?;
            Ok(describe_catalog(language, &c))
        }
        PluginCommand::Install {
            source,
            no_enable,
            approve,
            daemon,
        } => install(source, !no_enable, approve.accept_permissions, daemon),
        PluginCommand::Update {
            id,
            source,
            approve,
            daemon,
        } => update(id, source, approve.accept_permissions, daemon),
        PluginCommand::Rollback { id, daemon } => {
            let (client, url) = daemon.client()?;
            block_on(async {
                let job = client.rollback_plugin(id).await.with_context(|| {
                    say!(language, "cli-plugin-rolling-back", id = id, url = url)
                })?;
                finish_started(&client, job, true, Done::RolledBack).await
            })
        }
        PluginCommand::Remove { id, daemon } => {
            let (client, url) = daemon.client()?;
            block_on(async {
                let job = client
                    .remove_plugin(id)
                    .await
                    .with_context(|| say!(language, "cli-plugin-removing", id = id, url = url))?;
                Ok(finish(&client, job, true, Done::Removed).await?.0)
            })
        }
        PluginCommand::Enable { id, daemon } => action(daemon, id, Action::Enable),
        PluginCommand::Disable { id, daemon } => action(daemon, id, Action::Disable),
        PluginCommand::Start { id, daemon } => action(daemon, id, Action::Start),
        PluginCommand::Stop { id, daemon } => action(daemon, id, Action::Stop),
        PluginCommand::Logs { id, tail, daemon } => {
            let (client, url) = daemon.client()?;
            let logs = block_on(async { Ok(client.plugin_logs(id, Some(*tail)).await?) })
                .with_context(|| say!(language, "cli-plugin-reading-log", id = id, url = url))?;
            Ok(logs.lines.join("\n"))
        }
        PluginCommand::New(args) => author::new(args),
        PluginCommand::Pack(args) => author::pack(args),
        PluginCommand::Keygen(args) => author::keygen(args),
        PluginCommand::Sign(args) => author::sign(args),
        PluginCommand::Verify(args) => author::verify(args),
        PluginCommand::CatalogEntry(args) => author::catalog_entry(args),
        PluginCommand::CatalogCheck(args) => author::catalogue::check(args),
        PluginCommand::CatalogIndex(args) => author::catalogue::index(args),
    }
}

fn install(source: &Source, enable: bool, accept: bool, daemon: &Daemon) -> anyhow::Result<String> {
    let language = Language::detect();
    let (client, url) = daemon.client()?;
    block_on(async {
        let job = if let Some(archive) = &source.archive {
            let upload = read_upload(
                archive,
                source.signature.as_deref(),
                source.public_key.as_deref(),
                enable,
            )?;
            client.upload_plugin(&upload, accept).await
        } else {
            let id = source
                .id
                .clone()
                .with_context(|| say!(language, "cli-plugin-source-missing"))?;
            client
                .install_plugin(
                    &PluginInstallRequest {
                        id,
                        version: source.version.clone(),
                        enable: Some(enable),
                    },
                    accept,
                )
                .await
        }
        .with_context(|| say!(language, "cli-plugin-installing", url = url))?;
        finish_started(&client, job, accept, Done::Installed).await
    })
}

fn update(
    id: &str,
    source: &UpdateSource,
    accept: bool,
    daemon: &Daemon,
) -> anyhow::Result<String> {
    let language = Language::detect();
    let (client, url) = daemon.client()?;
    block_on(async {
        let job = if let Some(archive) = &source.archive {
            let upload = read_upload(
                archive,
                source.signature.as_deref(),
                source.public_key.as_deref(),
                true,
            )?;
            client.upload_plugin_update(id, &upload, accept).await
        } else {
            client
                .update_plugin(
                    id,
                    &PluginUpdateRequest {
                        version: source.version.clone(),
                    },
                    accept,
                )
                .await
        }
        .with_context(|| say!(language, "cli-plugin-updating", id = id, url = url))?;
        finish_started(&client, job, accept, Done::Updated).await
    })
}

#[derive(Clone, Copy)]
enum Action {
    Enable,
    Disable,
    Start,
    Stop,
}

fn action(daemon: &Daemon, id: &str, what: Action) -> anyhow::Result<String> {
    let language = Language::detect();
    let (client, url) = daemon.client()?;
    let p = block_on(async {
        Ok(match what {
            Action::Enable => client.enable_plugin(id).await?,
            Action::Disable => client.disable_plugin(id).await?,
            Action::Start => client.start_plugin(id).await?,
            Action::Stop => client.stop_plugin(id).await?,
        })
    })
    .with_context(|| say!(language, "cli-plugin-switching", id = id, url = url))?;
    let (id, version) = (&p.id, &p.version);
    let state = state_name(language, p.state.state);
    Ok(match what {
        Action::Enable => {
            say!(
                language,
                "cli-plugin-enabled",
                id = id,
                version = version,
                state = state
            )
        }
        Action::Disable => {
            say!(
                language,
                "cli-plugin-disabled",
                id = id,
                version = version,
                state = state
            )
        }
        Action::Start => {
            say!(
                language,
                "cli-plugin-starting",
                id = id,
                version = version,
                state = state
            )
        }
        Action::Stop => {
            say!(
                language,
                "cli-plugin-stopped",
                id = id,
                version = version,
                state = state
            )
        }
    })
}

/// What a finished job did.
#[derive(Clone, Copy)]
enum Done {
    Installed,
    Updated,
    RolledBack,
    Removed,
}

/// [`finish`] and then wait until the new version runs or has failed, so that success is not
/// reported for a plugin that does not start.
async fn finish_started(
    client: &Client,
    job: Job,
    accepted: bool,
    done: Done,
) -> anyhow::Result<String> {
    let (text, id) = finish(client, job, accepted, done).await?;
    let deadline = Instant::now() + START_WAIT;
    // The job did its work, so a question that fails now changes only the note.
    let Ok(mut plugin) = client.plugin(&id).await else {
        return Ok(text);
    };
    while !settled(&plugin) && Instant::now() < deadline {
        tokio::time::sleep(START_POLL).await;
        match client.plugin(&id).await {
            Ok(next) => plugin = next,
            Err(_) => break,
        }
    }
    Ok(format!(
        "{text}\n{}",
        start_note(Language::detect(), &plugin)
    ))
}

/// Whether there is nothing left to wait for. A disabled plugin is not started.
fn settled(p: &PluginDto) -> bool {
    match p.state.state {
        PluginRunState::Running | PluginRunState::Failed => true,
        PluginRunState::Stopped => !p.enabled,
        PluginRunState::Starting | PluginRunState::Stopping => false,
    }
}

fn start_note(language: Language, p: &PluginDto) -> String {
    let why = p
        .state
        .error
        .as_ref()
        .map_or_default(|error| format!(": {error}"));
    match p.state.state {
        PluginRunState::Running => say!(language, "cli-plugin-runs"),
        PluginRunState::Failed => {
            say!(language, "cli-plugin-start-failed", why = why, id = p.id)
        }
        PluginRunState::Stopped if !p.enabled => say!(language, "cli-plugin-not-enabled"),
        state => say!(
            language,
            "cli-plugin-still",
            state = state_name(language, state),
            why = why,
            id = p.id
        ),
    }
}

/// The sentence for a finished job, and the id of its plugin.
async fn finish(
    client: &Client,
    job: Job,
    accepted: bool,
    done: Done,
) -> anyhow::Result<(String, String)> {
    let language = Language::detect();
    if !accepted {
        eprintln!("{}", say!(language, "cli-plugin-asks", job = job.id));
    }
    let finished = follow(client, job, None, |job| {
        let percent = job.progress.fraction.unwrap_or_default() * 100.0;
        format!(
            "{percent:5.1} %  {}",
            job.progress.message.as_deref().unwrap_or("")
        )
    })
    .await?;
    succeeded(&finished)?;
    let result = finished.result.unwrap_or_default();
    let id = result["id"].as_str().unwrap_or("plugin");
    let plugin = match result["version"].as_str() {
        Some(version) => format!("{id} {version}"),
        None => id.to_owned(),
    };
    let text = match done {
        Done::Installed => say!(language, "cli-plugin-installed", plugin = plugin),
        Done::Updated => say!(language, "cli-plugin-updated", plugin = plugin),
        Done::RolledBack => say!(language, "cli-plugin-rolled-back", plugin = plugin),
        Done::Removed => say!(language, "cli-plugin-removed", plugin = plugin),
    };
    Ok((text, id.to_owned()))
}

fn state_name(language: Language, s: PluginRunState) -> String {
    match s {
        PluginRunState::Stopped => say!(language, "cli-plugin-state-stopped"),
        PluginRunState::Starting => say!(language, "cli-plugin-state-starting"),
        PluginRunState::Running => say!(language, "cli-plugin-state-running"),
        PluginRunState::Stopping => say!(language, "cli-plugin-state-stopping"),
        PluginRunState::Failed => say!(language, "cli-plugin-state-failed"),
    }
}

fn trust_name(language: Language, t: PluginTrustDto) -> String {
    match t {
        PluginTrustDto::Official => say!(language, "cli-plugin-trust-official"),
        PluginTrustDto::Catalog => say!(language, "cli-plugin-trust-catalogue"),
        PluginTrustDto::Unlisted => say!(language, "cli-plugin-trust-unlisted"),
    }
}

fn enabled_name(language: Language, enabled: bool) -> String {
    if enabled {
        say!(language, "cli-plugin-is-enabled")
    } else {
        say!(language, "cli-plugin-is-disabled")
    }
}

fn describe_list(language: Language, items: &[PluginDto]) -> String {
    if items.is_empty() {
        return say!(language, "cli-plugin-none");
    }
    let mut out = String::new();
    for p in items {
        let _ = writeln!(
            out,
            "{:<24} {:<12} {:<14} {:<14} {}{}",
            p.id,
            p.version,
            state_name(language, p.state.state),
            trust_name(language, p.trust),
            enabled_name(language, p.enabled),
            if p.in_use {
                format!(", {}", say!(language, "cli-plugin-in-use"))
            } else {
                String::new()
            }
        );
    }
    out.trim_end().to_owned()
}

fn describe(language: Language, p: &PluginDto) -> String {
    let list = |v: &[String]| {
        if v.is_empty() {
            say!(language, "cli-plugin-nothing")
        } else {
            v.join(", ")
        }
    };
    let kinds = |v: &[ferrosky_proto::PluginExtensionItemDto]| {
        list(&v.iter().map(|d| d.kind.clone()).collect::<Vec<_>>())
    };
    let yes_no = |on: bool| {
        if on {
            say!(language, "cli-plugin-yes")
        } else {
            say!(language, "cli-plugin-no")
        }
    };
    let mut lines = vec![
        format!("{} ({}) {}", p.name, p.id, p.version),
        say!(
            language,
            "cli-plugin-info-state",
            state = state_name(language, p.state.state),
            why = p.state.error.as_ref().map_or_default(|e| format!(" ({e})"))
        ),
        say!(
            language,
            "cli-plugin-info-trust",
            trust = trust_name(language, p.trust),
            enabled = enabled_name(language, p.enabled)
        ),
    ];
    if p.in_use {
        lines.push(say!(language, "cli-plugin-info-in-use"));
    }
    if let Some(version) = &p.previous_version {
        lines.push(say!(
            language,
            "cli-plugin-info-previous",
            version = version
        ));
    }
    lines.push(say!(
        language,
        "cli-plugin-info-licence",
        licence = p.license,
        repository = p.repository
    ));
    lines.push(say!(
        language,
        "cli-plugin-info-scope",
        scope = p.scope.as_str(),
        requested = list(&p.permissions.devices),
        granted = list(&p.granted.devices)
    ));
    lines.push(say!(
        language,
        "cli-plugin-info-access",
        network = yes_no(p.granted.network),
        frames = yes_no(p.granted.frame_stream)
    ));
    lines.push(say!(
        language,
        "cli-plugin-info-adds",
        instructions = kinds(&p.extensions.instructions),
        triggers = kinds(&p.extensions.triggers),
        panels = p.extensions.panels
    ));
    lines.join("\n")
}

fn describe_catalog(language: Language, c: &PluginCatalogDto) -> String {
    if !c.cached {
        return say!(language, "cli-plugin-no-catalogue");
    }
    let date = c.generated_at.as_deref().unwrap_or("?");
    let mut out = if c.verified {
        say!(language, "cli-plugin-catalogue-of", date = date)
    } else {
        say!(language, "cli-plugin-catalogue-unverified", date = date)
    };
    for e in &c.entries {
        let newest = e.releases.iter().rev().find(|r| r.compatible).map_or_else(
            || say!(language, "cli-plugin-no-release"),
            |r| r.version.clone(),
        );
        let installed = e.installed.as_ref().map_or_default(|v| {
            format!(
                " [{}]",
                say!(language, "cli-plugin-has-version", version = v)
            )
        });
        let _ = write!(
            out,
            "\n{:<24} {:<14} {:<26} {}{installed}",
            e.id,
            trust_name(language, e.trust),
            newest,
            e.description
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrosky_proto::{
        PluginExtensionsDto, PluginGrantedPermissionsDto, PluginPermissionsDto, PluginStateDto,
        Scope,
    };

    fn plugin() -> PluginDto {
        PluginDto {
            id: "demo-plugin".into(),
            name: "Demo".into(),
            version: "1.2.0".into(),
            previous_version: Some("1.1.0".into()),
            license: "MPL-2.0".into(),
            repository: "https://example.org/demo".into(),
            trust: PluginTrustDto::Unlisted,
            enabled: true,
            state: PluginStateDto {
                state: PluginRunState::Running,
                pid: Some(1),
                crashes: 0,
                restart_in_ms: None,
                error: None,
            },
            scope: Scope::Control,
            permissions: PluginPermissionsDto {
                devices: vec!["camera".into()],
                ..PluginPermissionsDto::default()
            },
            granted: PluginGrantedPermissionsDto {
                devices: vec!["camera".into()],
                ..PluginGrantedPermissionsDto::default()
            },
            extensions: PluginExtensionsDto::default(),
            registered: None,
            health: None,
            in_use: false,
        }
    }

    #[test]
    fn describes_plugins() {
        let text = describe_list(Language::English, &[plugin()]);
        assert!(
            text.contains("demo-plugin") && text.contains("running"),
            "{text}"
        );
        assert_eq!(
            describe_list(Language::English, &[]),
            "No plugins installed"
        );
        let info = describe(Language::English, &plugin());
        assert!(info.contains("Previous version: 1.1.0"), "{info}");
        assert!(info.contains("granted: camera"), "{info}");
        assert!(
            describe_catalog(Language::English, &PluginCatalogDto::default())
                .contains("No plugin catalogue")
        );
    }

    #[test]
    fn says_whether_the_new_version_runs() {
        let mut p = plugin();
        assert!(settled(&p));
        assert_eq!(start_note(Language::English, &p), "State: running");
        p.state.state = PluginRunState::Starting;
        p.state.error = Some("exited".to_owned());
        assert!(!settled(&p));
        assert!(start_note(Language::English, &p).starts_with("State: still starting: exited"));
        p.state.state = PluginRunState::Failed;
        assert!(settled(&p));
        assert!(start_note(Language::English, &p).starts_with("State: failed: exited"));
        p.state.state = PluginRunState::Stopped;
        assert!(!settled(&p));
        p.enabled = false;
        assert!(settled(&p));
        assert_eq!(
            start_note(Language::English, &p),
            "State: stopped (not enabled)"
        );
    }
}
