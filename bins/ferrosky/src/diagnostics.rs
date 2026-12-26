// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! `ferrosky diagnostics`: download a diagnostics bundle from a running daemon.

use std::path::{Path, PathBuf};

use anyhow::Context as _;
use clap::Args;
use ferrosky_client::{Client, ClientConfig};
use ferrosky_proto::DiagnosticsOptions;

use crate::i18n::{Language, say};

#[derive(Args)]
pub(super) struct Diagnostics {
    /// Output file or directory (default: the daemon's file name in the current directory).
    #[arg(long, short)]
    out: Option<PathBuf>,
    /// Days of logs to include (1-14).
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=14))]
    days: Option<u32>,
    /// Include the archives of the three newest guiding incidents.
    #[arg(long)]
    include_incidents: bool,
    /// Keep the site latitude and longitude unmasked.
    #[arg(long)]
    include_location: bool,
    /// Leave out the guide logs.
    #[arg(long)]
    no_guide_logs: bool,
    /// Daemon instance whose registered port is used.
    #[arg(long, default_value = "default", value_parser = super::instance_name, allow_hyphen_values = true)]
    instance: String,
    /// Daemon URL (overrides --instance), e.g. `http://astropi:7420`.
    #[arg(long, env = "FERROSKY_URL")]
    url: Option<String>,
    /// API token with the admin scope (not needed on the daemon's own host).
    #[arg(long, env = "FERROSKY_TOKEN", hide_env_values = true)]
    token: Option<String>,
}

impl Diagnostics {
    fn options(&self) -> DiagnosticsOptions {
        DiagnosticsOptions {
            days: self.days,
            include_guide_logs: Some(!self.no_guide_logs),
            include_incidents: Some(self.include_incidents),
            include_location: Some(self.include_location),
            include_site_names: None,
        }
    }

    fn base_url(&self) -> anyhow::Result<String> {
        self.url
            .clone()
            .map_or_else(|| crate::daemon::local_url(&self.instance), Ok)
    }
}

/// Where the bundle goes: `out` itself, `out/<name>` for a directory, `./<name>` without `out`.
fn target(out: Option<&Path>, name: &str) -> PathBuf {
    match out {
        Some(path) if path.is_dir() => path.join(name),
        Some(path) => path.to_path_buf(),
        None => PathBuf::from(name),
    }
}

pub(super) fn run(args: &Diagnostics) -> anyhow::Result<String> {
    let language = Language::detect();
    let url = args.base_url()?;
    let mut config = ClientConfig::new(
        url.parse()
            .with_context(|| say!(language, "cli-invalid-url", url = url))?,
    );
    if let Some(token) = args.token.as_deref().filter(|t| !t.trim().is_empty()) {
        config = config.with_token(token.trim());
    }
    let client = Client::new(config)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let bundle = runtime
        .block_on(client.system_diagnostics(&args.options()))
        .with_context(|| say!(language, "cli-diagnostics-requesting", url = url))?;
    let name = bundle
        .file_name
        .unwrap_or_else(|| "ferrosky-diagnostics.zip".to_owned());
    let path = target(args.out.as_deref(), &name);
    let mut part = path.clone().into_os_string();
    part.push(".part");
    let part = PathBuf::from(part);
    std::fs::write(&part, &bundle.zip)
        .with_context(|| say!(language, "cli-diagnostics-writing", path = part.display()))?;
    std::fs::rename(&part, &path)
        .with_context(|| say!(language, "cli-diagnostics-writing", path = path.display()))?;
    Ok(say!(
        language,
        "cli-diagnostics-saved",
        bytes = bundle.zip.len(),
        path = path.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_paths() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(target(None, "a.zip"), PathBuf::from("a.zip"));
        assert_eq!(target(Some(dir.path()), "a.zip"), dir.path().join("a.zip"));
        let file = dir.path().join("mine.zip");
        assert_eq!(target(Some(&file), "a.zip"), file);
    }

    #[test]
    fn url_override_wins() {
        let args = Diagnostics {
            out: None,
            days: Some(2),
            include_incidents: true,
            include_location: false,
            no_guide_logs: true,
            instance: "default".into(),
            url: Some("http://pi:7421".into()),
            token: None,
        };
        assert_eq!(args.base_url().unwrap(), "http://pi:7421");
        let o = args.options();
        assert_eq!(o.days, Some(2));
        assert_eq!(o.include_guide_logs, Some(false));
        assert_eq!(o.include_incidents, Some(true));
        assert_eq!(o.include_location, Some(false));
    }
}
