// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The platform panels in the workstation against a simulator daemon: notifications, site and
//! time, the planetarium card, live stacking, the MCP address, and the panels that stay hidden
//! while the daemon lacks the capability.

mod tests {
    use super::super::{App, Area, CaptureTab, SettingsTab, tests as app_tests};
    use crate::platform::{notifications, site_sync};
    use crate::test_window::BuildCtx;
    use crate::theme::Theme;
    use crate::ui_preferences::Language;
    use eframe::egui;
    use egui_kittest::{Harness, kittest::Queryable};
    use ferrosky_proto::platform::SystemCapabilitiesDto;
    use serde_json::json;
    use std::time::{Duration, Instant};

    type H<'a, 'b> = Harness<'a, &'b mut App>;

    #[allow(clippy::mut_mut)] // the harness state is the borrowed app
    fn harness(app: &mut App, theme: Theme, language: Language) -> H<'_, '_> {
        app.theme = theme;
        app.interface.language = language;
        let mut init = true;
        let mut h = Harness::builder()
            .with_size(egui::vec2(810.0, 550.0))
            .build_ctx_state(
                move |ctx, app: &mut &mut App| {
                    if std::mem::take(&mut init) {
                        app.theme.apply(ctx);
                        ctx.request_repaint();
                    } else {
                        app.show(&mut crate::test_window::root(ctx));
                    }
                },
                app,
            );
        h.run_steps(4);
        h
    }

    fn wait(h: &mut H<'_, '_>, what: &str, done: impl Fn(&App) -> bool) {
        let start = Instant::now();
        while !done(h.state()) {
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "timed out waiting for {what}"
            );
            h.step();
            std::thread::sleep(Duration::from_millis(10));
        }
        h.run_steps(3);
    }

    /// Step until `done` holds for the drawn frame.
    fn until(h: &mut H<'_, '_>, what: &str, done: impl Fn(&H<'_, '_>) -> bool) {
        let start = Instant::now();
        while !done(h) {
            assert!(
                start.elapsed() < Duration::from_secs(40),
                "timed out waiting for {what}"
            );
            h.step();
            std::thread::sleep(Duration::from_millis(15));
        }
        h.run_steps(3);
    }

    fn shown(h: &H<'_, '_>, text: &str) -> bool {
        h.query_all_by_label_contains(text).next().is_some()
    }

    fn press(h: &mut H<'_, '_>, label: &str) {
        h.get_by_label(label).scroll_to_me();
        h.run_steps(4);
        h.get_by_label(label).click();
        h.run_steps(4);
    }

    fn capabilities(fields: &serde_json::Value) -> SystemCapabilitiesDto {
        let mut value = json!({"simulatorEnabled": true, "alpacaEnabled": false,
            "ascomEnabled": false, "tlsEnabled": false, "mdnsEnabled": false,
            "systemMetricsSupported": true, "serialPortsSupported": true});
        value
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn platform_panels_against_simulator_daemon() {
        let (daemon, mut app, ctx, _profile, _temp) = app_tests::workstation_fixture();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            app_tests::pump(&mut app, &ctx, "capabilities", |app| app.features.known());
            assert!(
                app.features.livestack(),
                "the simulator daemon has live stacking"
            );
            let kinds = app.features.notification_kinds().len();
            assert_ne!(kinds, 0);
            let client = app.client.clone().unwrap();
            for language in [Language::English, Language::German] {
                notifications_flow(&mut app, &client, language);
            }
            site_flow(&mut app, &client);
            livestack_flow(&mut app);
            capability_gate(&mut app);
            let known = app.features.clone();
            planetarium_flow(&mut app);
            app.features = known;
            mcp_card(&mut app);
            web_flow(&mut app, &client);
            plugin_places(&mut app);
        }));
        app_tests::runtime_shutdown(daemon, app);
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
    }

    /// The panels of plugins appear at their places and leave with the plugin.
    fn plugin_places(app: &mut App) {
        let language = Language::English;
        let panel = |place: &str| {
            json!({"id": place.to_lowercase(), "title": format!("Panel {place}"),
                "placement": place, "items": [{"type": "text", "text": format!("Text {place}")}]})
        };
        let panels = ["rigTab", "imagingSide", "toolsPage"].map(panel).to_vec();
        app.shell.nav.area = Area::Settings;
        app.settings_tab = SettingsTab::SiteTime;
        let mut h = harness(app, Theme::Dark, language);
        wait(&mut h, "the first reading of the panels", |a| {
            a.plugin_panels.read_once()
        });
        assert!(shown(&h, "Plugins"), "the daemon runs plugins");
        h.state_mut().settings_tab = SettingsTab::Plugins;
        until(&mut h, "the empty list of plugins", |h| {
            shown(h, language.t("plugins-none")) && shown(h, language.t("plugins-from-file"))
        });
        let found = vec![crate::plugins::Described::new("ring", "Ring", panels)];
        h.state_mut().plugin_panels.loaded(Ok(found));
        h.run_steps(4);
        // A page of its own, with an entry in the rail.
        assert!(!shown(&h, "Text toolsPage"));
        press(&mut h, "Ring");
        assert!(matches!(h.state().shell.nav.area, Area::Plugin(_)));
        let page = h.state().shell.nav.area;
        assert!(shown(&h, "Text toolsPage"));

        h.state_mut().shell.nav.area = Area::Rig;
        h.run_steps(6);
        assert!(shown(&h, "From plugins"));
        h.get_by_label_contains("Panel rigTab").scroll_to_me();
        h.run_steps(4);
        h.get_by_label_contains("Panel rigTab").click();
        h.run_steps(4);
        assert!(shown(&h, "Text rigTab"));

        // No room beside the image in the smallest window: a tab.
        h.state_mut().shell.nav.area = Area::Capture;
        h.run_steps(6);
        assert!(!shown(&h, "Text imagingSide"));
        press(&mut h, "Plugins");
        assert!(shown(&h, "Text imagingSide"));
        h.set_size(egui::vec2(1600.0, 900.0));
        h.run_steps(6);
        assert_eq!(h.state().capture_tab, CaptureTab::Frames);
        assert!(shown(&h, "Text imagingSide"), "beside the image");
        h.set_size(egui::vec2(810.0, 550.0));

        // The plugin stops while its pages are open.
        h.state_mut().plugin_panels.loaded(Ok(Vec::new()));
        for (area, text) in [
            (Area::Capture, "Text imagingSide"),
            (Area::Rig, "Text rigTab"),
            (page, "Text toolsPage"),
        ] {
            h.state_mut().shell.nav.area = area;
            h.run_steps(6);
            assert!(!shown(&h, text), "{text}");
        }
        // The page waits for its plugin and leads to the place where plugins are managed.
        assert!(
            h.query_by_role_and_label(egui::accesskit::Role::Button, "Ring")
                .is_none(),
            "no entry without the plugin"
        );
        press(&mut h, language.t("plugins-page-manage"));
        assert_eq!(h.state().shell.nav.area, Area::Settings);
        assert_eq!(h.state().settings_tab, SettingsTab::Plugins);
        h.state_mut().shell.nav.area = page;
        let again = crate::plugins::Described::new("ring", "Ring", vec![panel("toolsPage")]);
        h.state_mut().plugin_panels.loaded(Ok(vec![again]));
        h.run_steps(4);
        assert!(shown(&h, "Text toolsPage"), "the plugin runs again");
    }

    fn notifications_flow(app: &mut App, client: &ferrosky_client::Client, language: Language) {
        crate::i18n::set_error_language(language);
        app.notifications.clear();
        app.shell.nav.area = Area::Settings;
        app.settings_tab = SettingsTab::Notifications;
        let mut h = harness(app, Theme::Dark, language);
        wait(&mut h, "notification data", |a| {
            a.notifications.data().is_some()
        });
        // The frame that received the data was drawn before it arrived.
        until(&mut h, "the empty list of channels", |h| {
            shown(h, language.t("platform-notify-no-channels"))
        });
        drop(h);

        // A webhook that nobody listens to: saving works, the test fails with the reason.
        let runtime = app.runtime.handle().clone();
        let input = ferrosky_proto::NotificationChannelInput {
            name: "Unreachable hook".into(),
            enabled: Some(true),
            rules: Some(vec![ferrosky_proto::NotificationRule::SequenceFinished]),
            settings: ferrosky_proto::ChannelSettingsInput::Webhook {
                url: Some(ferrosky_proto::NotificationSecretInput::Value(
                    "http://127.0.0.1:9/hook".into(),
                )),
                token: None,
            },
        };
        let saved = runtime.block_on(
            notifications::Action::Save {
                id: None,
                etag: None,
                input: Box::new(input),
            }
            .execute(client.clone()),
        );
        assert!(
            matches!(saved, notifications::Update::Saved(Ok(()))),
            "{saved:?}"
        );
        let loaded = runtime.block_on(notifications::Action::Load.execute(client.clone()));
        app.notifications.apply(loaded);
        let channel = app.notifications.data().unwrap().channels[0].clone();
        assert_eq!(channel.name, "Unreachable hook");

        // The secret is never shown; editing without a new value keeps it.
        let edit = ferrosky_proto::NotificationChannelInput {
            name: "Hook".into(),
            enabled: Some(true),
            rules: Some(vec![]),
            settings: ferrosky_proto::ChannelSettingsInput::Webhook {
                url: None,
                token: None,
            },
        };
        let edited = runtime.block_on(
            notifications::Action::Save {
                id: Some(channel.id),
                etag: Some(channel.etag.clone()),
                input: Box::new(edit),
            }
            .execute(client.clone()),
        );
        assert!(
            matches!(edited, notifications::Update::Saved(Ok(()))),
            "{edited:?}"
        );
        let loaded = runtime.block_on(notifications::Action::Load.execute(client.clone()));
        app.notifications.apply(loaded);
        let channel = app.notifications.data().unwrap().channels[0].clone();
        let ferrosky_proto::ChannelSettingsView::Webhook { url, .. } = &channel.settings else {
            panic!("not a webhook: {channel:?}");
        };
        assert!(
            url.set,
            "the stored address survived an edit without a value"
        );

        let mut h = harness(app, Theme::Night, language);
        h.run_steps(4);
        assert!(shown(&h, "Hook"));
        assert!(
            !shown(&h, "127.0.0.1:9/hook"),
            "a secret address is never drawn"
        );
        // The test button follows the job and ends with the reason in words.
        h.get_all_by_label(language.t("platform-notify-test"))
            .next()
            .unwrap()
            .click();
        let word = if language == Language::English {
            "failed"
        } else {
            "fehlgeschlagen"
        };
        until(&mut h, "the failed test", |h| shown(h, word));
        drop(h);

        // Delete it again through the form of the page.
        let gone = runtime.block_on(
            notifications::Action::Delete {
                id: channel.id,
                etag: channel.etag.clone(),
            }
            .execute(client.clone()),
        );
        assert!(
            matches!(gone, notifications::Update::Deleted(_)),
            "{gone:?}"
        );
    }

    /// The switch turns the page on and off on a daemon that has the browser client, and says why
    /// it cannot on one without (a checkout where `web/dist` was never built).
    fn web_flow(app: &mut App, client: &ferrosky_client::Client) {
        let runtime = app.runtime.handle().clone();
        app.remote = crate::remote::Panel::default();
        app.shell.nav.area = Area::Settings;
        app.settings_tab = SettingsTab::Web;
        let installed = runtime.block_on(client.web_interface()).unwrap().available;
        let page = client.base_url().clone();
        let status = || {
            runtime.block_on(async {
                let page = reqwest::Client::builder().no_proxy().build().unwrap();
                page.get(client.base_url().clone())
                    .send()
                    .await
                    .unwrap()
                    .status()
                    .as_u16()
            })
        };
        // Without the page the address is like any other: 404, or 401 for a caller without rights.
        assert_ne!(status(), 200, "{page} is off by default");
        let mut h = harness(app, Theme::Dark, Language::English);
        until(&mut h, "the switch", |h| shown(h, "The web server is off."));
        if !installed {
            assert!(shown(&h, "is not installed"));
            return;
        }
        // The password comes first; this daemon has none yet.
        assert!(shown(&h, "Set the password first"));
        runtime
            .block_on(crate::access_password::set(
                client,
                crate::access_password::Secret::new("sternklare Nacht".to_owned()),
            ))
            .unwrap();
        h.state_mut().web.clear();
        until(&mut h, "the password", |h| {
            shown(h, "Turn web server on") && !shown(h, "Set the password first")
        });
        press(&mut h, "Turn web server on");
        until(&mut h, "the server", |h| shown(h, "The web server is on."));
        assert_eq!(status(), 200);
        assert!(shown(&h, "Open in browser"));
        press(&mut h, "Turn web server off");
        until(&mut h, "the end", |h| shown(h, "The web server is off."));
        assert_ne!(status(), 200);
    }

    fn site_flow(app: &mut App, client: &ferrosky_client::Client) {
        crate::i18n::set_error_language(Language::English);
        let runtime = app.runtime.handle().clone();
        app.site_sync.clear();
        app.shell.nav.area = Area::Settings;
        app.settings_tab = SettingsTab::SiteTime;
        let mut h = harness(app, Theme::Dark, Language::English);
        until(&mut h, "the site", |h| shown(h, "Ferrosky time"));
        // Without a receiver or a planetarium program nothing about them is on the page.
        assert!(!shown(&h, "GNSS"));
        drop(h);

        // A far move is refused, then applied after the confirmation.
        let far = ferrosky_proto::SiteSyncRequest {
            source: ferrosky_proto::SiteSyncSource::Device,
            latitude_deg: Some(-33.9),
            longitude_deg: Some(151.2),
            elevation_m: Some(10.0),
            timeout_s: None,
            planetarium: None,
            confirm: false,
        };
        let first =
            runtime.block_on(site_sync::Action::Site(Box::new(far)).execute(client.clone()));
        let site_sync::Update::Site(request, Err(site_sync::Failure::FarMove { distance_km, .. })) =
            first
        else {
            panic!("a far move must ask first: {first:?}");
        };
        assert!(distance_km > 10.0);
        let mut confirmed = *request;
        confirmed.confirm = true;
        let second =
            runtime.block_on(site_sync::Action::Site(Box::new(confirmed)).execute(client.clone()));
        assert!(
            matches!(&second, site_sync::Update::Site(_, Ok(done)) if done.changed),
            "{second:?}"
        );
        // GNSS is not configured on the simulator: syncing from it says so in words.
        let gnss = ferrosky_proto::SiteSyncRequest {
            source: ferrosky_proto::SiteSyncSource::Gnss,
            latitude_deg: None,
            longitude_deg: None,
            elevation_m: None,
            timeout_s: Some(1.0),
            planetarium: None,
            confirm: false,
        };
        let third =
            runtime.block_on(site_sync::Action::Site(Box::new(gnss)).execute(client.clone()));
        assert!(
            matches!(&third, site_sync::Update::Site(_, Err(site_sync::Failure::Text(text)))
                if text.contains("GNSS")),
            "{third:?}"
        );
        // The clock of this computer: the daemon agrees within the minimum offset.
        let time = runtime.block_on(
            site_sync::Action::Time {
                source: ferrosky_proto::TimeSyncSource::Client,
                force: false,
            }
            .execute(client.clone()),
        );
        assert!(
            matches!(time, site_sync::Update::Time(_, Ok(_))),
            "{time:?}"
        );
    }

    fn livestack_flow(app: &mut App) {
        app.livestack.clear();
        app.shell.nav.area = Area::Capture;
        app.capture_tab = CaptureTab::Frames;
        let mut h = harness(app, Theme::Dark, Language::English);
        press(&mut h, Language::English.t("platform-capture-live"));
        until(&mut h, "the session list", |h| {
            shown(h, Language::English.t("platform-live-none"))
        });
        press(&mut h, Language::English.t("platform-live-start"));
        wait(&mut h, "the new session", |a| {
            a.livestack.selected().is_some()
        });
        until(&mut h, "the preview hint", |h| {
            shown(h, Language::English.t("platform-live-no-stack"))
        });
        // Stopping asks first and frees the stack.
        press(&mut h, Language::English.t("platform-live-stop"));
        assert!(shown(&h, Language::English.t("platform-live-stop-body")));
        h.get_all_by_label(Language::English.t("platform-live-stop"))
            .last()
            .unwrap()
            .click();
        until(&mut h, "the stop", |h| {
            shown(h, Language::English.t("platform-live-stopped-note"))
        });
        until(&mut h, "the stopped session", |h| {
            shown(h, Language::English.t("platform-live-restart"))
        });
        press(&mut h, Language::English.t("platform-live-restart"));
        until(&mut h, "the restart", |h| {
            shown(h, Language::English.t("platform-live-started-note"))
        });
        // Remove it: asks, then the list is empty again.
        until(&mut h, "the running session", |h| {
            shown(h, Language::English.t("platform-live-stop"))
        });
        press(&mut h, Language::English.t("platform-live-remove"));
        h.get_all_by_label(Language::English.t("platform-live-remove"))
            .last()
            .unwrap()
            .click();
        until(&mut h, "the removal", |h| {
            shown(h, Language::English.t("platform-live-removed-note"))
        });
    }

    fn capability_gate(app: &mut App) {
        // An older daemon: no tabs, and the live stack never takes the workspace.
        let known = app.features.clone();
        app.features.set(capabilities(&json!({})));
        app.shell.nav.area = Area::Capture;
        app.capture_tab = CaptureTab::LiveStack;
        let h = harness(app, Theme::Dark, Language::English);
        assert!(!shown(&h, Language::English.t("platform-capture-live")));
        drop(h);
        assert_eq!(app.capture_tab, CaptureTab::Frames);
        // The notification page says why it is empty.
        app.shell.nav.area = Area::Settings;
        app.settings_tab = SettingsTab::Notifications;
        let h = harness(app, Theme::Dark, Language::English);
        assert!(shown(
            &h,
            Language::English.t("platform-notify-unavailable")
        ));
        drop(h);
        app.features = known;
    }

    fn planetarium_flow(app: &mut App) {
        app.planetarium.clear();
        // Without a program in the capabilities the card does not exist.
        app.shell.nav.area = Area::Targets;
        let mut caps = capabilities(&json!({"livestackAvailable": true}));
        app.features.set(caps.clone());
        let h = harness(app, Theme::Dark, Language::English);
        assert!(!shown(&h, Language::English.t("platform-planetarium-get")));
        drop(h);
        caps.planetarium_sources = vec!["stellarium".to_owned()];
        app.features.set(caps);
        let mut h = harness(app, Theme::Night, Language::English);
        wait(&mut h, "the catalogue", App::usable);
        press(&mut h, Language::English.t("platform-planetarium-get"));
        // The simulator has no planetarium configured: the reason comes back in words.
        until(&mut h, "the planetarium answer", |h| {
            shown(h, "No planetarium program is configured")
        });
    }

    /// The page switches the running daemon.
    fn mcp_card(app: &mut App) {
        app.shell.nav.area = Area::Settings;
        app.settings_tab = SettingsTab::Mcp;
        app.mcp.clear();
        let on = |h: &H<'_, '_>| shown(h, Language::English.t("platform-mcp-turn-off"));
        let off = |h: &H<'_, '_>| shown(h, Language::English.t("platform-mcp-turn-on"));
        let mut h = harness(app, Theme::Dark, Language::English);
        until(&mut h, "the MCP switch", on);
        let target = format!("{}/mcp", h.state().address.trim_end_matches('/'));
        assert!(shown(&h, &target));
        press(&mut h, Language::English.t("platform-mcp-turn-off"));
        until(&mut h, "MCP off", off);
        press(&mut h, Language::English.t("platform-mcp-turn-on"));
        until(&mut h, "MCP on again", on);
    }
}
