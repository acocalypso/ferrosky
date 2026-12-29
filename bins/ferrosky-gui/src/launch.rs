// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! How the window starts and which daemon it controls: command-line flags, `FERROSKY_URL`,
//! the remembered choice, and the connection screen.
//!
//! Only [`Start::Local`] may start or lease a daemon on this computer. A remote connection
//! never holds a local lease, so it never keeps a local daemon alive.

use crate::i18n::tr;
use crate::setup::{Mode, Preferences};
use crate::theme::components::{Severity, status_text};
use crate::theme::{self, Theme};
use crate::ui_preferences::Language;
use eframe::egui::{self, RichText};

/// Most recent remote addresses kept in the workstation settings.
pub(super) const RECENT_LIMIT: usize = 5;

/// Usage text for `--help`.
pub(super) const USAGE: &str = "\
Usage: ferrosky-gui [--local | --remote <url> | --no-connect]

  --local          Connect to Ferrosky on this computer (start the bundled daemon or
                   attach to the installed service).
  --remote <url>   Connect to a remote Ferrosky daemon, for example http://rig.local:7420.
                   Never starts a daemon on this computer.
  --no-connect     Open the connection screen without connecting.
  -h, --help       Show this help.
  -V, --version    Show the version.

Without a flag, FERROSKY_URL (and FERROSKY_TOKEN) select a remote daemon. Otherwise the
remembered connection is used when \"Always start with this connection\" is set, and the
connection screen opens when it is not.";

/// A connection flag from the command line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Flag {
    Local,
    Remote(String),
    NoConnect,
}

/// What the command line asks for.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Command {
    Run(Option<Flag>),
    Help,
    Version,
}

/// Parse the GUI arguments (without the program name).
///
/// # Errors
/// An unknown argument, a missing URL or more than one connection flag.
pub(super) fn parse(args: impl IntoIterator<Item = String>) -> Result<Command, String> {
    let mut flag = None;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let next = match arg.as_str() {
            "-h" | "--help" => return Ok(Command::Help),
            "-V" | "--version" => return Ok(Command::Version),
            "--local" => Flag::Local,
            "--no-connect" => Flag::NoConnect,
            "--remote" => match args.next() {
                Some(url) if !url.trim().is_empty() && !url.starts_with("--") => {
                    Flag::Remote(url.trim().to_owned())
                }
                _ => {
                    return Err(
                        "--remote needs the daemon address, for example http://rig.local:7420."
                            .into(),
                    );
                }
            },
            other => match other.strip_prefix("--remote=") {
                Some(url) if !url.trim().is_empty() => Flag::Remote(url.trim().to_owned()),
                Some(_) => return Err("--remote needs the daemon address.".into()),
                // macOS can pass a process serial number when started from Finder.
                None if other.starts_with("-psn_") => continue,
                None => return Err(format!("Unknown argument {other}. See --help.")),
            },
        };
        if flag.replace(next).is_some() {
            return Err("Use only one of --local, --remote and --no-connect.".into());
        }
    }
    Ok(Command::Run(flag))
}

/// The connection a window starts with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Start {
    /// Show the connection screen; start and lease nothing.
    Screen,
    /// Start or attach to the daemon on this computer.
    Local,
    /// Connect directly to this address; never start a local daemon.
    Remote(String),
}

/// Choose the start connection. Precedence: command-line flag, then `FERROSKY_URL`, then the
/// remembered choice when "always start with this connection" is set, else the screen.
pub(super) fn resolve(
    flag: Option<&Flag>,
    env_url: Option<&str>,
    saved: Option<&Preferences>,
) -> Start {
    match flag {
        Some(Flag::NoConnect) => return Start::Screen,
        Some(Flag::Local) => return Start::Local,
        Some(Flag::Remote(url)) => return Start::Remote(url.clone()),
        None => {}
    }
    if let Some(url) = env_url.map(str::trim).filter(|url| !url.is_empty()) {
        return Start::Remote(url.to_owned());
    }
    match saved {
        Some(saved) if saved.auto_connect => match saved.mode {
            Mode::Desktop => Start::Local,
            Mode::Remote if !saved.remote_address.trim().is_empty() => {
                Start::Remote(saved.remote_address.trim().to_owned())
            }
            Mode::Remote => Start::Screen,
        },
        _ => Start::Screen,
    }
}

/// Remember `start` as the last choice and keep the recent remote list short and unique.
pub(super) fn remember(preferences: &mut Preferences, start: &Start, always: bool) {
    preferences.auto_connect = always;
    match start {
        Start::Screen => {}
        Start::Local => preferences.mode = Mode::Desktop,
        Start::Remote(address) => {
            let address = normalise(address);
            preferences.mode = Mode::Remote;
            preferences.remote_address.clone_from(&address);
            preferences
                .recent
                .retain(|recent| normalise(recent) != address);
            preferences.recent.insert(0, address);
            preferences.recent.truncate(RECENT_LIMIT);
        }
    }
}

/// What a user types or pastes as a daemon address: `host`, `host:port` or a full address, as
/// the web client reads it. Without a scheme it is `http` on Ferrosky's port. Text that is no
/// `http` or `https` address stays as typed, so connecting says what is wrong with it.
pub(super) fn daemon_address(input: &str) -> String {
    let text = input.trim();
    parse_address(text).unwrap_or_else(|| text.to_owned())
}

fn parse_address(text: &str) -> Option<String> {
    let bare = !text.contains("://");
    let mut url = if text.parse::<std::net::Ipv6Addr>().is_ok() {
        reqwest::Url::parse(&format!("http://[{text}]"))
    } else if bare {
        reqwest::Url::parse(&format!("http://{text}"))
    } else {
        reqwest::Url::parse(text)
    }
    .ok()?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str()?.is_empty() {
        return None;
    }
    // Port 80 drops out of a parsed address, so it is looked for in the text.
    let port_80 = text.ends_with(":80") || text.contains(":80/");
    if bare && url.port().is_none() && !port_80 {
        url.set_port(Some(ferrosky_app::config::DEFAULT_PORT))
            .ok()?;
    }
    let path = url.path().trim_end_matches('/');
    let path = path.strip_suffix("/api/v1").unwrap_or(path);
    Some(format!("{}{path}", url.origin().ascii_serialization()))
}

/// Canonical form of a daemon address (`http://host:port/`), or the trimmed text.
pub(super) fn normalise(address: &str) -> String {
    reqwest::Url::parse(address.trim()).map_or_else(|_| address.trim().to_owned(), String::from)
}

/// Short label of a daemon address: `host:port`.
pub(super) fn host_label(address: &str) -> String {
    reqwest::Url::parse(address.trim())
        .ok()
        .and_then(|url| {
            let host = url.host_str()?.to_owned();
            Some(match url.port() {
                Some(port) => format!("{host}:{port}"),
                None => host,
            })
        })
        .unwrap_or_else(|| address.trim().to_owned())
}

/// Whether the address names this computer.
pub(super) fn loopback(address: &str) -> bool {
    reqwest::Url::parse(address.trim()).is_ok_and(|url| {
        url.host_str().is_some_and(|host| {
            host == "localhost"
                || host
                    .trim_matches(['[', ']'])
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback())
        })
    })
}

/// What the user chose on the connection screen.
pub(super) enum Action {
    Local,
    Remote {
        address: String,
        token: String,
    },
    /// A saved connection; its token comes from the connection store.
    Saved(String),
    /// Find another computer and sign in there.
    SignIn,
    Close,
    Theme(Theme),
}

/// The connection screen state.
#[derive(Default)]
pub(super) struct Screen {
    pub(super) open: bool,
    /// "Always start with this connection".
    pub(super) always: bool,
    address: String,
    token: String,
    show_token: bool,
    notice: Option<String>,
}

/// What the screen shows besides its own fields.
pub(super) struct View<'a> {
    pub(super) language: Language,
    pub(super) theme: Theme,
    /// Connections saved on this computer; `None` while loading.
    pub(super) saved: Option<&'a [String]>,
    pub(super) recent: &'a [String],
    /// Label of the current connection, when the screen can return to it.
    pub(super) current: Option<String>,
    pub(super) error: Option<&'a str>,
}

impl Screen {
    /// Open the screen. `always` reflects the remembered setting.
    pub(super) fn open(&mut self, always: bool) {
        self.open = true;
        self.always = always;
    }

    /// Open with an address filled in and the token field shown, with an explanation.
    pub(super) fn ask_token(&mut self, address: &str, notice: String) {
        self.open = true;
        address.clone_into(&mut self.address);
        self.show_token = true;
        self.notice = Some(notice);
    }

    /// Fill the address field (for example after a failed command-line address).
    pub(super) fn set_address(&mut self, address: &str) {
        address.clone_into(&mut self.address);
    }

    /// Show a message on the screen.
    pub(super) fn set_notice(&mut self, notice: String) {
        self.notice = Some(notice);
    }

    /// Clear the transient fields after a choice.
    fn chosen(&mut self) {
        self.open = false;
        self.token.clear();
        self.notice = None;
    }

    /// Paint the screen into the central panel.
    pub(super) fn show(&mut self, ui: &mut egui::Ui, view: &View<'_>) -> Option<Action> {
        let mut action = None;
        egui::ScrollArea::vertical().show(ui, |ui| {
            let width = (ui.available_width() - crate::theme::space(ui).section).min(600.0);
            let margin = ((ui.available_width() - width) / 2.0).max(0.0);
            ui.horizontal(|ui| {
                ui.add_space(margin);
                ui.vertical(|ui| {
                    ui.set_width(width);
                    action = self.content(ui, view);
                });
            });
        });
        if action
            .as_ref()
            .is_some_and(|action| !matches!(action, Action::SignIn | Action::Theme(_)))
        {
            self.chosen();
        }
        action
    }

    fn content(&mut self, ui: &mut egui::Ui, view: &View<'_>) -> Option<Action> {
        let language = view.language;
        let palette = view.theme.palette();
        ui.add_space(crate::theme::space(ui).region);
        theme::title(ui, language.t("setup-launch-title"));
        ui.label(RichText::new(language.t("setup-launch-intro")).color(palette.muted));
        if let Some(notice) = self.notice.as_deref().or(view.error) {
            ui.add_space(crate::theme::space(ui).inline);
            status_text(ui, Severity::Danger, notice);
        }
        ui.add_space(crate::theme::space(ui).inline);
        // Visible before the choice it applies to, also at 1280 x 720.
        ui.checkbox(&mut self.always, language.t("setup-launch-always"))
            .on_hover_text(language.t_attr("setup-launch-always", "tooltip"));
        ui.add_space(crate::theme::space(ui).stack);
        let mut action = Self::local_card(ui, view);
        action = self.remote_card(ui, view).or(action);
        action = Self::recent_card(ui, view).or(action);
        action = Self::footer(ui, view).or(action);
        ui.add_space(crate::theme::space(ui).region);
        action
    }

    /// The card for the daemon on this computer.
    fn local_card(ui: &mut egui::Ui, view: &View<'_>) -> Option<Action> {
        let language = view.language;
        let mut action = None;
        card(ui, |ui| {
            ui.label(RichText::new(language.t("setup-launch-local")).strong());
            ui.label(language.t("setup-launch-local-detail"));
            ui.add_space(crate::theme::space(ui).inline);
            if ui
                .add(primary(language.t("setup-launch-local-connect")))
                .clicked()
            {
                action = Some(Action::Local);
            }
        });
        ui.add_space(crate::theme::space(ui).stack);
        action
    }

    /// Saved, discovered and typed remote daemons.
    fn remote_card(&mut self, ui: &mut egui::Ui, view: &View<'_>) -> Option<Action> {
        let language = view.language;
        let palette = view.theme.palette();
        let mut action = None;
        card(ui, |ui| {
            ui.label(RichText::new(language.t("setup-launch-remote")).strong());
            ui.label(language.t("setup-launch-remote-detail"));
            ui.add_space(crate::theme::space(ui).inline);
            match view.saved {
                None => {
                    ui.spinner();
                }
                Some([]) => {
                    ui.weak(language.t("setup-launch-none-saved"));
                }
                Some(saved) => {
                    ui.label(
                        RichText::new(language.t("setup-launch-saved"))
                            .small()
                            .color(palette.muted),
                    );
                    for address in saved {
                        if row(
                            ui,
                            &host_label(address),
                            address,
                            language.t("setup-launch-connect"),
                        ) {
                            action = Some(Action::Saved(address.clone()));
                        }
                    }
                }
            }
            ui.add_space(crate::theme::space(ui).inline);
            if ui
                .add(
                    egui::Button::new(language.t("setup-launch-sign-in"))
                        .min_size(egui::vec2(0.0, 32.0)),
                )
                .on_hover_text(language.t_attr("setup-launch-sign-in", "tooltip"))
                .clicked()
            {
                action = Some(Action::SignIn);
            }
            ui.add_space(crate::theme::space(ui).stack);
            let label = ui.label(language.t("setup-launch-address"));
            let mut submit = false;
            ui.horizontal(|ui| {
                let field = ui
                    .add(
                        crate::theme::components::input(
                            ui,
                            &mut self.address,
                            crate::theme::components::FieldWidth::Default,
                            crate::remote::ADDRESS_EXAMPLE,
                        )
                        .desired_width((ui.available_width() - 110.0).max(120.0)),
                    )
                    .labelled_by(label.id);
                submit |=
                    field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                submit |= ui
                    .add_enabled(
                        !self.address.trim().is_empty(),
                        egui::Button::new(language.t("setup-launch-connect"))
                            .min_size(egui::vec2(96.0, 28.0)),
                    )
                    .clicked();
            });
            if self.address.trim().is_empty() {
                status_text(
                    ui,
                    Severity::Info,
                    language.t("dialogs-remote-address-missing"),
                );
            }
            self.token_field(ui, language);
            if submit && !self.address.trim().is_empty() {
                action = Some(Action::Remote {
                    address: daemon_address(&self.address),
                    token: if self.show_token {
                        self.token.trim().to_owned()
                    } else {
                        String::new()
                    },
                });
            }
        });
        action
    }

    /// The token, for those who have one.
    fn token_field(&mut self, ui: &mut egui::Ui, language: Language) {
        ui.checkbox(&mut self.show_token, language.t("setup-launch-needs-token"));
        if self.show_token {
            let label = ui.label(language.t("setup-launch-token"));
            ui.add(
                crate::theme::components::input(
                    ui,
                    &mut self.token,
                    crate::theme::components::FieldWidth::Default,
                    "",
                )
                .password(true)
                .desired_width(f32::INFINITY),
            )
            .labelled_by(label.id);
        }
    }

    /// Recent remote addresses that are not saved.
    fn recent_card(ui: &mut egui::Ui, view: &View<'_>) -> Option<Action> {
        let language = view.language;
        let mut action = None;
        let saved = view.saved.unwrap_or_default();
        let recent: Vec<&String> = view
            .recent
            .iter()
            .filter(|recent| !saved.iter().any(|s| normalise(s) == normalise(recent)))
            .collect();
        if !recent.is_empty() {
            ui.add_space(crate::theme::space(ui).stack);
            card(ui, |ui| {
                ui.label(RichText::new(language.t("setup-launch-recent")).strong());
                for address in recent {
                    if row(
                        ui,
                        &host_label(address),
                        address,
                        language.t("setup-launch-connect"),
                    ) {
                        action = Some(Action::Remote {
                            address: address.clone(),
                            token: String::new(),
                        });
                    }
                }
            });
        }

        action
    }

    /// Start-up preference, appearance and the way back.
    fn footer(ui: &mut egui::Ui, view: &View<'_>) -> Option<Action> {
        let language = view.language;
        let palette = view.theme.palette();
        let mut action = None;
        ui.add_space(crate::theme::space(ui).section);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(language.t("setup-launch-appearance")).color(palette.muted));
            let mut chosen = view.theme;
            ui.selectable_value(
                &mut chosen,
                Theme::Day,
                language.t("setup-launch-theme-day"),
            );
            ui.selectable_value(
                &mut chosen,
                Theme::Dark,
                language.t("setup-launch-theme-dark"),
            );
            ui.selectable_value(
                &mut chosen,
                Theme::Night,
                language.t("setup-launch-theme-night"),
            );
            if chosen != view.theme {
                action = Some(Action::Theme(chosen));
            }
        });
        // Escape belongs to a dialog that lies over the screen.
        let dialog = ui.ctx().memory(|memory| memory.top_modal_layer().is_some());
        if let Some(current) = &view.current {
            ui.add_space(crate::theme::space(ui).inline);
            if ui
                .button(tr!(
                    language,
                    "setup-launch-back",
                    connection = current.as_str()
                ))
                .clicked()
                || (!dialog && ui.input(|input| input.key_pressed(egui::Key::Escape)))
            {
                action = Some(Action::Close);
            }
        }
        action
    }
}

fn primary(text: &str) -> theme::components::Button {
    theme::components::Button::primary(text)
}

/// One labelled row with an action button; returns whether it was clicked.
fn row(ui: &mut egui::Ui, label: &str, hover: &str, button: &str) -> bool {
    ui.horizontal(|ui| {
        ui.label(label).on_hover_text(hover);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add(theme::components::Button::secondary(button))
                .clicked()
        })
        .inner
    })
    .inner
}

fn card(ui: &mut egui::Ui, content: impl FnOnce(&mut egui::Ui)) {
    theme::components::Card::new().show(ui, |ui| {
        ui.set_width(ui.available_width());
        content(ui);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Result<Command, String> {
        parse(list.iter().map(|arg| (*arg).to_owned()))
    }

    #[test]
    fn flags_parse_and_conflict() {
        assert_eq!(args(&[]), Ok(Command::Run(None)));
        assert_eq!(args(&["--local"]), Ok(Command::Run(Some(Flag::Local))));
        assert_eq!(
            args(&["--no-connect"]),
            Ok(Command::Run(Some(Flag::NoConnect)))
        );
        assert_eq!(
            args(&["--remote", "http://rig:7420"]),
            Ok(Command::Run(Some(Flag::Remote("http://rig:7420".into()))))
        );
        assert_eq!(
            args(&["--remote=http://rig:7420"]),
            Ok(Command::Run(Some(Flag::Remote("http://rig:7420".into()))))
        );
        assert_eq!(args(&["--help"]), Ok(Command::Help));
        assert_eq!(
            args(&["-psn_0_1234", "--local"]),
            Ok(Command::Run(Some(Flag::Local)))
        );
        assert!(args(&["--remote"]).is_err());
        assert!(args(&["--remote", "--local"]).is_err());
        assert!(args(&["--local", "--no-connect"]).is_err());
        assert!(args(&["--bogus"]).is_err());
    }

    fn saved(mode: Mode, address: &str, always: bool) -> Preferences {
        Preferences {
            mode,
            remote_address: address.into(),
            auto_connect: always,
            ..Preferences::default()
        }
    }

    #[test]
    fn start_follows_flag_then_environment_then_remembered_choice() {
        let local = saved(Mode::Desktop, "", true);
        let remote = saved(Mode::Remote, "http://pi:7420", true);
        // First run: no settings, no flag.
        assert_eq!(resolve(None, None, None), Start::Screen);
        // Flags win over everything.
        assert_eq!(
            resolve(Some(&Flag::NoConnect), Some("http://x:1"), Some(&local)),
            Start::Screen
        );
        assert_eq!(
            resolve(Some(&Flag::Local), Some("http://x:1"), Some(&remote)),
            Start::Local
        );
        assert_eq!(
            resolve(Some(&Flag::Remote("http://y:2".into())), None, Some(&local)),
            Start::Remote("http://y:2".into())
        );
        // FERROSKY_URL keeps working and never starts the local daemon.
        assert_eq!(
            resolve(None, Some("http://x:1"), Some(&local)),
            Start::Remote("http://x:1".into())
        );
        assert_eq!(resolve(None, Some("  "), None), Start::Screen);
        // Remembered choice only when "always start" is set.
        assert_eq!(resolve(None, None, Some(&local)), Start::Local);
        assert_eq!(
            resolve(None, None, Some(&remote)),
            Start::Remote("http://pi:7420".into())
        );
        assert_eq!(
            resolve(None, None, Some(&saved(Mode::Desktop, "", false))),
            Start::Screen
        );
        assert_eq!(
            resolve(None, None, Some(&saved(Mode::Remote, "", true))),
            Start::Screen
        );
    }

    #[test]
    fn legacy_settings_keep_starting_automatically() {
        let legacy: Preferences =
            serde_json::from_str(r#"{"mode":"remote","remoteAddress":"http://pi:7420"}"#).unwrap();
        assert!(legacy.auto_connect);
        assert_eq!(
            resolve(None, None, Some(&legacy)),
            Start::Remote("http://pi:7420".into())
        );
        assert!(!Preferences::default().auto_connect);
    }

    #[test]
    fn typed_addresses_are_completed() {
        for (typed, meant) in [
            (" rig.local ", "http://rig.local:7420"),
            ("rig.local:8000", "http://rig.local:8000"),
            ("rig.local:80", "http://rig.local"),
            ("192.168.1.20/", "http://192.168.1.20:7420"),
            ("::1", "http://[::1]:7420"),
            ("[fe80::1]:9000", "http://[fe80::1]:9000"),
            ("https://rig.local", "https://rig.local"),
            ("http://rig.local/api/v1/", "http://rig.local"),
            (
                "HTTP://Rig.local:7420/ferrosky/",
                "http://rig.local:7420/ferrosky",
            ),
            ("ftp://rig.local", "ftp://rig.local"),
            ("", ""),
        ] {
            assert_eq!(daemon_address(typed), meant, "{typed}");
        }
    }

    #[test]
    fn escape_over_a_dialog_keeps_the_screen_and_connect_says_why() {
        use crate::test_window::BuildCtx as _;
        use crate::theme::components::{Dialog, DialogSize};
        use egui_kittest::{Harness, kittest::Queryable as _};
        type Bench = (Screen, bool, bool);
        let mut first = true;
        let mut h = Harness::builder()
            .with_size(egui::vec2(810.0, 1200.0))
            .build_ctx_state(
                move |ctx, (screen, dialog, closed): &mut Bench| {
                    if std::mem::take(&mut first) {
                        Theme::Dark.apply(ctx);
                        ctx.request_repaint();
                        return;
                    }
                    let view = View {
                        language: Language::English,
                        theme: Theme::Dark,
                        saved: Some(&[]),
                        recent: &[],
                        current: Some("rig.local:7420".into()),
                        error: None,
                    };
                    egui::CentralPanel::default().show(&mut crate::test_window::root(ctx), |ui| {
                        *closed |= matches!(screen.show(ui, &view), Some(Action::Close));
                    });
                    if *dialog {
                        let shown =
                            Dialog::new("over", DialogSize::Small, "Over").show(ctx, |ui, _| {
                                ui.label("over");
                            });
                        *dialog = !shown.close_requested;
                    }
                },
                (Screen::default(), true, false),
            );
        h.run_steps(4);
        let why = Language::English.t("dialogs-remote-address-missing");
        assert!(h.query_by_label(why).is_some());
        h.key_press(egui::Key::Escape);
        h.run_steps(4);
        let (_, dialog, closed) = h.state();
        assert!(!dialog && !closed);
        h.key_press(egui::Key::Escape);
        h.run_steps(4);
        assert!(h.state().2);
    }

    #[test]
    fn remembering_keeps_recent_remotes_unique_and_short() {
        let mut preferences = Preferences::default();
        for port in 1..=7 {
            remember(
                &mut preferences,
                &Start::Remote(format!("http://pi:{port}")),
                false,
            );
        }
        remember(
            &mut preferences,
            &Start::Remote("http://pi:3/".into()),
            true,
        );
        assert_eq!(preferences.recent.len(), RECENT_LIMIT);
        assert_eq!(preferences.recent[0], "http://pi:3/");
        assert_eq!(
            preferences
                .recent
                .iter()
                .filter(|r| r.as_str() == "http://pi:3/")
                .count(),
            1
        );
        assert!(preferences.auto_connect);
        assert_eq!(preferences.mode, Mode::Remote);
        remember(&mut preferences, &Start::Local, false);
        assert_eq!(preferences.mode, Mode::Desktop);
        assert!(!preferences.auto_connect);
        assert_eq!(host_label("http://rig.local:7420/"), "rig.local:7420");
    }
}
