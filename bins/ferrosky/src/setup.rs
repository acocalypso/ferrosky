// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! `ferrosky setup`: the first steps on a computer without a screen, and the same answers later.
//!
//! It starts the daemon, asks in plain words whether browsers and AI programs may connect, opens
//! the firewall, sets the access password and shows how the first phone gets in. Every answer is also an option, for
//! scripts and installers.

use std::fmt::Write as _;
use std::io::IsTerminal as _;
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{Context as _, bail};
use clap::{Args, ValueEnum};
use ferrosky_client::Client;
use ferrosky_proto::web::{WebInterfaceDto, WebInterfaceRequest};
use ferrosky_proto::{AccessStatusDto, McpServerDto, McpServerRequest};

use crate::daemon::{Host, NotRunning, block_on};
use crate::i18n::{Language, say};
use crate::{password, qr};

mod hotspot;
mod indi;
mod pictures;

/// How long a daemon that was just started may take to answer.
const START: Duration = Duration::from_secs(40);

#[derive(Args)]
#[allow(clippy::struct_excessive_bools, reason = "one per command line flag")]
pub(super) struct Setup {
    /// Operate Ferrosky from a browser on this computer and in the network.
    #[arg(long, value_enum)]
    web: Option<Switch>,
    /// Let AI programs connect (MCP).
    #[arg(long, value_enum)]
    mcp: Option<Switch>,
    /// Start the daemon now and with the computer, without asking (Linux).
    #[arg(long)]
    start: bool,
    /// Open the port in the firewall of this computer, without asking (ufw or firewalld).
    #[arg(long)]
    firewall: bool,
    /// Read the access password as one line from standard input, if none is set yet.
    #[arg(long)]
    password_stdin: bool,
    /// Install the INDI server and these driver packages, separated by commas, for example
    /// `indi-eqmod,indi-gphoto`. `server` installs the server with its own drivers only (Linux).
    #[arg(long, value_delimiter = ',', value_name = "PACKAGES")]
    indi: Vec<String>,
    /// Open a Wi-Fi network of its own after a start without a known network, always or never (Linux).
    #[arg(long, value_enum)]
    hotspot: Option<hotspot::When>,
    /// Attach USB drives and save pictures on them while they are there (Linux without a desktop).
    #[arg(long, value_enum)]
    usb: Option<Switch>,
    /// Only show the current state.
    #[arg(long, conflicts_with_all = ["web", "mcp", "start", "firewall", "password_stdin", "indi", "hotspot", "usb"])]
    status: bool,
    #[command(flatten)]
    host: Host,
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Switch {
    On,
    Off,
}

/// The firewall that is active on this computer and the command that opens a port.
fn firewall(port: u16) -> Option<Vec<Vec<String>>> {
    let words = |line: String| line.split(' ').map(str::to_owned).collect::<Vec<_>>();
    if !cfg!(target_os = "linux") {
        return None;
    }
    let ufw = std::fs::read_to_string("/etc/ufw/ufw.conf").is_ok_and(|text| ufw_enabled(&text));
    if ufw {
        return Some(vec![words(format!("ufw allow {port}/tcp"))]);
    }
    let firewalld = Command::new("systemctl")
        .args(["is-active", "--quiet", "firewalld"])
        .status()
        .is_ok_and(|status| status.success());
    firewalld.then(|| {
        vec![
            words(format!("firewall-cmd --permanent --add-port={port}/tcp")),
            words("firewall-cmd --reload".to_owned()),
        ]
    })
}

fn ufw_enabled(config: &str) -> bool {
    config
        .lines()
        .any(|line| line.trim().eq_ignore_ascii_case("ENABLED=yes"))
}

fn open_firewall(commands: &[Vec<String>]) -> Result<(), String> {
    for words in commands {
        let (program, arguments) = words.split_first().ok_or_else(String::new)?;
        let output = Command::new(program)
            .args(arguments)
            .output()
            .map_err(|error| error.to_string())?;
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
        }
    }
    Ok(())
}

/// Connect, and offer to start the installed system service when nothing runs.
fn connect(args: &Setup, language: Language, asks: bool) -> anyhow::Result<Client> {
    let error = match block_on(args.host.connect()) {
        Ok((client, _)) => return Ok(client),
        Err(error) => error,
    };
    if !error.is::<NotRunning>() || args.host.url.is_some() {
        return Err(error);
    }
    if args.status || !cfg!(target_os = "linux") {
        let hint = say!(language, "cli-setup-start-first");
        return Err(error.context(hint));
    }
    let start =
        args.start || (asks && language.ask(&say!(language, "cli-setup-start-question"), true)?);
    if !start {
        let hint = say!(language, "cli-setup-not-running-unchanged");
        return Err(error.context(hint));
    }
    crate::service::install(&crate::ServiceOptions {
        instance: args.host.instance.clone(),
        user: false,
    })
    .context(say!(language, "cli-setup-cannot-start"))?;
    let started = Instant::now();
    loop {
        match block_on(args.host.connect()) {
            Ok((client, _)) => return Ok(client),
            Err(error) if started.elapsed() > START => {
                return Err(error.context(say!(
                    language,
                    "cli-setup-service-silent",
                    instance = args.host.instance
                )));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(500)),
        }
    }
}

async fn switch_web(client: &Client, on: bool) -> anyhow::Result<WebInterfaceDto> {
    let request = |network| WebInterfaceRequest {
        enabled: on,
        network,
    };
    if on && !client.web_interface().await?.network_always {
        match client.set_web_interface(&request(Some(true))).await {
            // This daemon opens to the network through its configuration only.
            Err(error)
                if error.problem().and_then(|p| p.reason.as_deref())
                    == Some("web-network-unavailable") => {}
            other => return Ok(other?),
        }
    }
    Ok(client.set_web_interface(&request(None)).await?)
}

/// What is switched on, and how to get in.
fn summary(
    language: Language,
    web: &WebInterfaceDto,
    mcp: &McpServerDto,
    password_set: bool,
) -> String {
    let state = |on: bool| {
        if on {
            say!(language, "cli-setup-on")
        } else {
            say!(language, "cli-setup-off")
        }
    };
    let mut text = format!(
        "{}: {}\n",
        say!(language, "cli-setup-web"),
        if web.available {
            state(web.enabled)
        } else {
            say!(language, "cli-setup-not-installed")
        }
    );
    for url in web.network_urls.iter().chain(&web.local_url) {
        let _ = writeln!(text, "  {url}");
    }
    if let Some(error) = &web.error {
        let _ = writeln!(text, "  {error}");
    }
    let _ = writeln!(
        text,
        "{}: {}",
        say!(language, "cli-setup-password"),
        if password_set {
            say!(language, "cli-setup-password-set")
        } else {
            say!(language, "cli-setup-password-missing")
        }
    );
    let _ = write!(
        text,
        "{}: {}",
        say!(language, "cli-setup-mcp"),
        state(mcp.enabled)
    );
    text
}

/// The way in for the first phone: a QR code of the address, then the password.
fn way_in(language: Language, web: &WebInterfaceDto, access: AccessStatusDto) -> Option<String> {
    let url = web.network_urls.first()?;
    // Scheme and host ignore case, and the encoder takes capital letters only.
    let picture = qr::render(&url.to_ascii_uppercase()).unwrap_or_default();
    Some(format!(
        "\n{}\n  1. {} {url}\n{picture}\n  2. {}\n",
        say!(language, "cli-setup-phone"),
        say!(language, "cli-setup-scan"),
        if access.password_set {
            say!(language, "cli-setup-sign-in")
        } else {
            without_password(language, access)
        },
    ))
}

/// What happens while no password is set.
fn without_password(language: Language, access: AccessStatusDto) -> String {
    if access.setup_open {
        say!(language, "cli-setup-first-device")
    } else {
        say!(language, "cli-setup-nobody")
    }
}

/// The password to set before browsers get in: asked for, or read for a script. `None` when one
/// is set already or a script gave none.
fn first_password(
    args: &Setup,
    language: Language,
    asks: bool,
    needed: bool,
    access: AccessStatusDto,
) -> anyhow::Result<Option<String>> {
    if access.password_set {
        return Ok(None);
    }
    if args.password_stdin {
        return password::from_stdin(language).map(Some);
    }
    if !(asks && needed) {
        return Ok(None);
    }
    println!("{}", say!(language, "cli-setup-password-purpose"));
    let password = password::ask(language)?;
    println!();
    Ok(Some(password))
}

fn offer_firewall(
    args: &Setup,
    language: Language,
    asks: bool,
    web: &WebInterfaceDto,
) -> anyhow::Result<()> {
    let Some(port) = web.network_urls.first().and_then(|url| {
        url.parse::<ferrosky_client::Url>()
            .ok()?
            .port_or_known_default()
    }) else {
        return Ok(());
    };
    let Some(commands) = firewall(port) else {
        return Ok(());
    };
    let question = say!(language, "cli-setup-firewall-question", port = port);
    let failed = if args.firewall || (asks && language.ask(&question, true)?) {
        open_firewall(&commands).err()
    } else {
        Some(String::new())
    };
    if let Some(reason) = failed {
        if !reason.is_empty() {
            println!("{reason}");
        }
        println!("{}", say!(language, "cli-setup-firewall-unchanged"));
        for words in &commands {
            println!("  sudo {}", words.join(" "));
        }
        println!();
    }
    Ok(())
}

#[allow(
    clippy::too_many_lines,
    reason = "the questions in the order the user sees them"
)]
pub(super) fn run(args: &Setup) -> anyhow::Result<String> {
    let language = Language::detect();
    let given = args.web.is_some()
        || args.mcp.is_some()
        || args.password_stdin
        || args.hotspot.is_some()
        || args.usb.is_some()
        || !args.indi.is_empty();
    let asks = !given && !args.status && std::io::stdin().is_terminal();
    if !given && !asks && !args.status && !args.start {
        bail!(say!(language, "cli-setup-no-terminal"));
    }
    let client = connect(args, language, asks)?;
    let (mut web, mut mcp, mut access) = block_on(async {
        Ok((
            client.web_interface().await?,
            client.mcp_server().await?,
            client.access_status().await?,
        ))
    })?;
    // INDI runs on the computer of the daemon, so another computer cannot install it.
    let indi_here = cfg!(target_os = "linux") && args.host.url.is_none();
    if !indi_here && !args.indi.is_empty() {
        bail!(say!(language, "cli-setup-indi-by-hand"));
    }
    if args.status {
        let mut text = summary(language, &web, &mcp, access.password_set);
        if indi_here && let Some((line, _)) = indi::state(language, &client) {
            let _ = write!(text, "\n{line}");
        }
        return Ok(text);
    }

    if args.hotspot.is_some() && args.host.url.is_some() {
        bail!(say!(language, "cli-setup-hotspot-impossible"));
    }
    if args.usb.is_some() && args.host.url.is_some() {
        bail!(say!(language, "cli-setup-usb-impossible"));
    }

    let want = |switch: Option<Switch>, question: &str, default: bool| match switch {
        Some(switch) => Ok(Some(switch == Switch::On)),
        None if asks => language.ask(question, default).map(Some),
        None => anyhow::Ok(None),
    };
    // Without a screen the browser is the way to operate Ferrosky.
    let headless = cfg!(target_os = "linux")
        && ["DISPLAY", "WAYLAND_DISPLAY"]
            .iter()
            .all(|name| std::env::var_os(name).is_none());
    let web_question = &say!(language, "cli-setup-web-question");
    let web_on = if web.available {
        want(args.web, web_question, web.enabled || headless)?
    } else if args.web == Some(Switch::On) {
        bail!(say!(language, "cli-setup-web-not-installed"));
    } else {
        None
    };
    let browsers = web_on.unwrap_or(web.enabled);
    let had_password = access.password_set;
    let new_password = first_password(args, language, asks, browsers, access)?;
    let mcp_on = if mcp.available {
        want(
            args.mcp,
            &say!(language, "cli-setup-mcp-question"),
            mcp.enabled,
        )?
    } else {
        None
    };
    block_on(async {
        // The password comes first: from then on the web server lets nobody in without it.
        if let Some(password) = &new_password {
            client.set_access_password(password).await?;
            access = client.access_status().await?;
        }
        if let Some(on) = web_on {
            web = switch_web(&client, on).await?;
        }
        if let Some(on) = mcp_on {
            mcp = client
                .set_mcp_server(&McpServerRequest {
                    enabled: Some(on),
                    ..McpServerRequest::default()
                })
                .await?;
        }
        Ok(())
    })?;
    if web_on == Some(true) || (args.firewall && web.enabled) {
        offer_firewall(args, language, asks, &web)?;
    }
    let indi_next = if indi_here {
        indi::offer(language, asks, &client, &args.indi)?
    } else {
        None
    };
    if args.host.url.is_none() {
        hotspot::offer(language, asks && headless, args.hotspot)?;
        let usb = args.usb.map(|switch| switch == Switch::On);
        pictures::offer_usb(language, asks && headless, usb)?;
    }
    let pictures = if args.host.url.is_none() {
        pictures::link_in_home(&args.host.instance)
    } else {
        None
    };

    let mut text = summary(language, &web, &mcp, access.password_set);
    if indi_here && let Some((line, _)) = indi::state(language, &client) {
        let _ = write!(text, "\n{line}");
    }
    if let Some(link) = pictures {
        let _ = write!(
            text,
            "\n{}",
            say!(language, "cli-setup-pictures", folder = link)
        );
    }
    if let Some(next) = indi_next {
        let _ = write!(text, "\n\n{next}");
    }
    if web_on == Some(true)
        && let Some(steps) = way_in(language, &web, access)
    {
        text.push('\n');
        text.push_str(&steps);
    } else if browsers && !access.password_set {
        let _ = write!(text, "\n\n{}", without_password(language, access));
    }
    if had_password && (browsers || args.password_stdin) {
        let _ = write!(text, "\n\n{}", say!(language, "cli-setup-password-change"));
    }
    if mcp_on == Some(true) {
        let _ = write!(text, "\n\n{}", say!(language, "cli-setup-mcp-next"));
    }
    if asks {
        let _ = write!(text, "\n\n{}", say!(language, "cli-setup-change-later"));
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_switch_of_ufw() {
        assert!(ufw_enabled("# comment\nENABLED=yes\nLOGLEVEL=low\n"));
        assert!(!ufw_enabled("#ENABLED=yes\nENABLED=no\n"));
    }

    #[test]
    fn the_summary_names_the_addresses() {
        let web = WebInterfaceDto {
            available: true,
            enabled: true,
            local_url: Some("http://127.0.0.1:7420/".into()),
            network_urls: vec!["http://10.0.0.5:7420/".into()],
            ..WebInterfaceDto::default()
        };
        let mcp = McpServerDto {
            available: true,
            enabled: false,
            tokenless_scope: ferrosky_proto::Scope::Read,
            toolsets: Vec::new(),
        };
        let text = summary(Language::English, &web, &mcp, false);
        assert!(
            text.contains("Web interface: on\n  http://10.0.0.5:7420/\n"),
            "{text}"
        );
        assert!(
            text.ends_with("Access password: not set\nAI programs (MCP): off"),
            "{text}"
        );
        assert!(qr::render(&web.network_urls[0].to_ascii_uppercase()).is_some());

        // The way in names the password, or who sets it.
        let steps = |password_set, setup_open| {
            let access = AccessStatusDto {
                password_set,
                setup_open,
            };
            way_in(Language::English, &web, access).unwrap()
        };
        assert!(steps(true, false).contains("2. Sign in with the password."));
        assert!(steps(false, true).contains("the first device in your network"));
        assert!(steps(false, false).contains("ferrosky password"));
    }
}
