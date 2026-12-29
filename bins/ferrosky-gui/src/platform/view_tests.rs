// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Every state of the platform panels in all three themes and both languages at the minimum
//! window size (810x550), without a daemon.

use super::livestack::{self, Done};
use super::notifications::{self, Kind};
use super::planetarium;
use super::site_sync::{self, Failure};
use super::{Features, mcp};
use crate::test_window::BuildCtx;
use crate::theme::Theme;
use crate::ui_preferences::Language;
use eframe::egui;
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use ferrosky_proto::{
    GnssStateDto, LivestackSessionList, PlanetariumTargetDto, SiteSyncRequest, SiteSyncResult,
    SystemTimeDto, TimeSyncResult, TimeSyncSource, Uuid,
};
use serde_json::{Value, json};

const WIDTH: f32 = 810.0;
const HEIGHT: f32 = 550.0;
const THEMES: [Theme; 3] = [Theme::Day, Theme::Dark, Theme::Night];
const LANGUAGES: [Language; 2] = [Language::English, Language::German];

fn each(mut check: impl FnMut(Theme, Language)) {
    for theme in THEMES {
        for language in LANGUAGES {
            check(theme, language);
        }
    }
}

/// A harness that draws `show` over the whole window with the theme applied.
fn harness<S: 'static>(
    theme: Theme,
    language: Language,
    state: S,
    mut show: impl FnMut(&mut egui::Ui, &mut S, Language) + 'static,
) -> Harness<'static, S> {
    crate::i18n::set_error_language(language);
    let mut first = true;
    let mut h = Harness::builder()
        .with_size(egui::vec2(WIDTH, HEIGHT))
        .build_ctx_state(
            move |ctx, state| {
                if std::mem::take(&mut first) {
                    theme.apply(ctx);
                    ctx.request_repaint();
                } else {
                    egui::CentralPanel::default().show(&mut crate::test_window::root(ctx), |ui| {
                        show(ui, state, language);
                    });
                }
            },
            state,
        );
    h.run_steps(6);
    h
}

/// No widget reaches past the window edge.
fn inside<S>(h: &Harness<'_, S>, what: &str) {
    for node in h.root().children_recursive() {
        let Some(rect) = node.accesskit_node().bounding_box() else {
            continue;
        };
        if rect.width() > 0.0 && rect.height() > 0.0 {
            assert!(
                rect.x0 >= -1.0 && rect.x1 <= f64::from(WIDTH) + 1.0,
                "{what}: {:?} is outside the window: {rect:?}",
                node.accesskit_node().label()
            );
        }
    }
}

fn shown<S>(h: &Harness<'_, S>, text: &str) -> bool {
    h.query_all_by_label_contains(text).next().is_some()
}

fn disabled<S>(h: &Harness<'_, S>, label: &str) -> bool {
    h.get_by_label(label).accesskit_node().is_disabled()
}

/// Scroll the one widget named `label` into view and click it.
fn press<S>(h: &mut Harness<'_, S>, label: &str) {
    h.get_by_label(label).scroll_to_me();
    h.run_steps(4);
    h.get_by_label(label).click();
    h.run_steps(4);
}

/// The same for the last widget with that name (a dialog button over a row button).
fn press_last<S>(h: &mut Harness<'_, S>, label: &str) {
    h.get_all_by_label(label).last().unwrap().scroll_to_me();
    h.run_steps(4);
    h.get_all_by_label(label).last().unwrap().click();
    h.run_steps(4);
}

fn timestamp(text: &str) -> Value {
    Value::String(text.to_owned())
}

// ---------------------------------------------------------------------------------------------
// Notifications

fn channels() -> Vec<Value> {
    vec![
        json!({"id": Uuid::from_u128(1), "name": "Phone", "enabled": true,
            "rules": ["sequenceFinished", "deviceLost", "sessionReport"],
            "target": "ntfy.sh",
            "settings": {"kind": "ntfy", "server": "https://ntfy.sh", "topic": "roof",
                "token": {"set": true}},
            "etag": "\"a1\""}),
        json!({"id": Uuid::from_u128(2), "name": "Observatory Discord channel with a very long name",
            "enabled": false, "rules": [], "target": "discord.com",
            "settings": {"kind": "discord", "webhookUrl": {"set": true}}, "etag": "\"b2\""}),
    ]
}

pub(crate) fn notification_data(with_channels: bool) -> notifications::Data {
    let rules: Vec<Value> = [
        "sequenceFinished",
        "sequenceFailed",
        "jobFailed",
        "deviceLost",
        "safetyUnsafe",
        "guidingLost",
        "meridianFlipFailed",
        "promptOpened",
        "imageSaveFailed",
        "sessionReport",
    ]
    .iter()
    .map(|id| {
        json!({"id": id, "summary": "x", "severity": "warning",
            "defaultEnabled": *id != "jobFailed" && *id != "promptOpened", "coalesceSeconds": 60})
    })
    .collect();
    let deliveries = if with_channels {
        vec![
            json!({"id": "1", "at": timestamp("2026-12-21T03:12:00Z"),
                "channelId": Uuid::from_u128(1), "channelName": "Phone", "rule": "sequenceFinished",
                "title": "Sequence finished: M 42", "outcome": "delivered", "attempts": 1}),
            json!({"id": "2", "at": timestamp("2026-12-21T02:40:00Z"),
                "channelId": Uuid::from_u128(2),
                "channelName": "Observatory Discord channel with a very long name",
                "rule": "deviceLost", "title": "Mount lost", "outcome": "failed", "attempts": 4,
                "error": "connection refused", "errorClass": "connect"}),
        ]
    } else {
        vec![]
    };
    let reports = if with_channels {
        vec![
            json!({"id": Uuid::from_u128(9), "openedAt": timestamp("2026-12-20T18:00:00Z"),
            "closedAt": timestamp("2026-12-21T03:12:00Z"), "closeReason": "sequenceFinished",
            "images": 240, "exposureS": 43_200.0, "targets": ["M 42", "NGC 7000", "IC 1396"]}),
        ]
    } else {
        vec![]
    };
    notifications::Data {
        channels: serde_json::from_value(Value::Array(if with_channels {
            channels()
        } else {
            vec![]
        }))
        .unwrap(),
        rules: serde_json::from_value(Value::Array(rules)).unwrap(),
        deliveries: serde_json::from_value(Value::Array(deliveries)).unwrap(),
        counters: serde_json::from_value(
            json!({"queued": 0, "delivered": 12, "failed": 3, "coalesced": 5, "dropped": 0}),
        )
        .unwrap(),
        reports: serde_json::from_value(Value::Array(reports)).unwrap(),
    }
}

type Notify = (notifications::Panel, Vec<notifications::Action>);

fn notify_harness(
    theme: Theme,
    language: Language,
    panel: notifications::Panel,
) -> Harness<'static, Notify> {
    harness(
        theme,
        language,
        (panel, Vec::new()),
        |ui, (panel, actions), language| {
            actions.extend(panel.show(ui, language, true, &[]));
        },
    )
}

#[test]
fn notifications_loading_error_empty_and_data() {
    each(|theme, language| {
        let l = language;
        // The first frame asks for the data and shows that it loads.
        let h = notify_harness(theme, l, notifications::Panel::default());
        assert!(matches!(
            h.state().1.first(),
            Some(notifications::Action::Load)
        ));
        assert!(shown(&h, l.t("platform-loading")));
        inside(&h, "notifications loading");
        // The daemon is unreachable.
        let mut panel = notifications::Panel::default();
        panel.set_failed("The daemon did not answer.");
        let mut h = notify_harness(theme, l, panel);
        assert!(shown(&h, "The daemon did not answer."));
        press(&mut h, l.t("platform-retry"));
        assert!(matches!(
            h.state().1.last(),
            Some(notifications::Action::Load)
        ));
        // Connected, no channel yet.
        let mut panel = notifications::Panel::default();
        panel.set_data(notification_data(false));
        let h = notify_harness(theme, l, panel);
        assert!(shown(&h, l.t("platform-notify-no-channels")));
        assert!(shown(&h, l.t("platform-notify-no-deliveries")));
        assert!(shown(&h, l.t("platform-report-none")));
        inside(&h, "notifications empty");
        // Channels, deliveries and reports.
        let mut panel = notifications::Panel::default();
        panel.set_data(notification_data(true));
        let h = notify_harness(theme, l, panel);
        assert!(shown(&h, "Phone"));
        assert!(shown(&h, "connection refused"));
        assert!(shown(&h, l.t("platform-report-send")));
        inside(&h, "notifications data");
        // Disconnected.
        let h = harness(
            theme,
            l,
            notifications::Panel::default(),
            |ui, panel, language| {
                let _ = panel.show(ui, language, false, &[]);
            },
        );
        assert!(shown(&h, l.t("platform-connect-first")));
    });
}

#[test]
fn notification_test_follows_its_job() {
    each(|theme, language| {
        let l = language;
        let phone = Uuid::from_u128(1);
        let mut panel = notifications::Panel::default();
        panel.set_data(notification_data(true));
        let mut h = notify_harness(theme, l, panel);
        h.get_all_by_label(l.t("platform-notify-test"))
            .next()
            .unwrap()
            .click();
        h.run_steps(4);
        assert!(
            matches!(h.state().1.last(), Some(notifications::Action::Test(id)) if *id == phone)
        );
        assert!(shown(
            &h,
            if l == Language::English {
                "Sending a test message to Phone"
            } else {
                "Testnachricht an Phone"
            }
        ));
        // The job fails with the daemon's reason in words.
        h.state_mut().0.apply(notifications::Update::Tested(
            phone,
            Err("Delivery to Phone failed: connection refused".into()),
        ));
        h.run_steps(3);
        assert!(shown(&h, "Delivery to Phone failed"));
        inside(&h, "notification test failed");
        h.state_mut().0.set_test(phone, "Phone", Some(Ok(())));
        h.run_steps(3);
        assert!(!shown(&h, "Delivery to Phone failed"));
        inside(&h, "notification test ok");
    });
}

#[test]
fn notification_editor_validates_keeps_secrets_and_confirms_deletes() {
    each(|theme, language| {
        let l = language;
        // A new channel: required fields show after the first save attempt.
        let mut panel = notifications::Panel::default();
        panel.set_data(notification_data(true));
        panel.open_new(Kind::Ntfy);
        let mut h = notify_harness(theme, l, panel);
        assert!(shown(&h, l.t("platform-notify-add-title")));
        inside(&h, "editor");
        press(&mut h, l.t("platform-notify-save"));
        assert!(
            h.state()
                .1
                .iter()
                .all(|a| !matches!(a, notifications::Action::Save { .. }))
        );
        assert!(shown(&h, l.t("platform-notify-required")));
        // Escape cancels without a request.
        h.key_press(egui::Key::Escape);
        h.run_steps(4);
        assert!(!h.state().0.editing());

        // An existing channel keeps its secret: nothing is sent for it.
        let mut panel = notifications::Panel::default();
        panel.set_data(notification_data(true));
        panel.open_first();
        let mut h = notify_harness(theme, l, panel);
        assert!(shown(&h, l.t("platform-notify-edit-title")));
        assert!(shown(&h, l.t("platform-notify-secret-clear")));
        press(&mut h, l.t("platform-notify-save"));
        let save = h
            .state()
            .1
            .iter()
            .find_map(|a| match a {
                notifications::Action::Save { id, etag, input } => {
                    Some((*id, etag.clone(), input.clone()))
                }
                _ => None,
            })
            .expect("a valid edit is saved");
        assert_eq!(save.0, Some(Uuid::from_u128(1)));
        assert_eq!(save.1.as_deref(), Some("\"a1\""));
        let sent = serde_json::to_value(&*save.2).unwrap();
        assert!(sent["settings"]["token"].is_null(), "{sent}");
        assert_eq!(sent["settings"]["topic"], "roof");

        // Deleting asks first, and the safe answer has the focus.
        let mut panel = notifications::Panel::default();
        panel.set_data(notification_data(true));
        panel.ask_delete_first();
        let mut h = notify_harness(theme, l, panel);
        assert!(shown(&h, l.t("platform-notify-delete-title")));
        assert!(h.get_by_label(l.t("platform-notify-keep")).is_focused());
        press(&mut h, l.t("platform-notify-keep"));
        assert!(
            h.state()
                .1
                .iter()
                .all(|a| !matches!(a, notifications::Action::Delete { .. }))
        );
        h.state_mut().0.ask_delete_first();
        h.run_steps(4);
        // The dialog's button is the last one with this name.
        press_last(&mut h, l.t("platform-notify-delete"));
        assert!(matches!(
            h.state().1.last(),
            Some(notifications::Action::Delete { id, .. }) if *id == Uuid::from_u128(1)
        ));
    });
}

#[test]
fn notification_report_opens_in_a_dialog() {
    each(|theme, language| {
        let mut panel = notifications::Panel::default();
        panel.set_data(notification_data(true));
        panel.set_opened(Uuid::from_u128(9), "# Session report\n\n- M 42: 120 frames");
        let mut h = notify_harness(theme, language, panel);
        assert!(shown(&h, language.t("platform-report-view")));
        assert!(shown(&h, "# Session report"));
        inside(&h, "report dialog");
        h.key_press(egui::Key::Escape);
        h.run_steps(4);
        assert!(!shown(&h, "# Session report"));
    });
}

// ---------------------------------------------------------------------------------------------
// Site and time

pub(crate) fn gnss(state: &str, extra: &Value) -> GnssStateDto {
    let mut value = json!({"state": state, "since": timestamp("2026-12-21T01:00:00Z")});
    value
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    serde_json::from_value(value).unwrap()
}

pub(crate) fn fix() -> Value {
    json!({"source": "gpsd", "fixAgeS": 4.0, "fix": {"latitudeDeg": 48.13743,
        "longitudeDeg": 11.57549, "elevationM": 519.6, "quality": "gps", "satellites": 9,
        "hdop": 1.1, "receivedAt": timestamp("2026-12-21T01:00:00Z")}})
}

pub(crate) fn system_time(offset: bool) -> SystemTimeDto {
    serde_json::from_value(
        json!({"utc": timestamp("2026-12-21T01:02:03Z"), "utcOffsetS": 3600,
        "clockSource": if offset { "offset" } else { "system" },
        "offsetS": if offset { 118.4 } else { 0.0 },
        "lastSyncAt": if offset { timestamp("2026-12-21T00:59:00Z") } else { Value::Null },
        "lastSyncSource": if offset { json!("client") } else { Value::Null },
        "canSetHostClock": false}),
    )
    .unwrap()
}

pub(crate) fn site() -> site_sync::Site {
    site_sync::Site {
        latitude_deg: 48.137,
        longitude_deg: 11.575,
        elevation_m: 520.0,
    }
}

type Sync = (site_sync::Panel, Vec<site_sync::Action>);

fn sync_harness(
    theme: Theme,
    language: Language,
    panel: site_sync::Panel,
) -> Harness<'static, Sync> {
    harness(
        theme,
        language,
        (panel, Vec::new()),
        |ui, (panel, actions), language| {
            let programs = ["stellarium".to_owned(), "hnsky".to_owned()];
            egui::ScrollArea::vertical().show(ui, |ui| {
                actions.extend(panel.show(ui, language, true, &programs));
            });
        },
    )
}

pub(crate) fn loaded(gnss: GnssStateDto, offset: bool) -> site_sync::Panel {
    let mut panel = site_sync::Panel::default();
    panel.set_loaded(Ok(site()), Ok(gnss), Ok(system_time(offset)));
    panel
}

#[test]
fn site_and_time_show_every_gnss_state() {
    each(|theme, language| {
        let l = language;
        let mut panel = site_sync::Panel::default();
        panel.set_loading();
        let h = sync_harness(theme, l, panel);
        assert!(shown(&h, l.t("platform-loading")));
        // The first frame of a fresh panel asks for the data.
        let h = sync_harness(theme, l, site_sync::Panel::default());
        assert!(matches!(h.state().1.first(), Some(site_sync::Action::Load)));
        for (state, extra, words) in [
            ("off", json!({}), "platform-time-from-device"),
            (
                "searching",
                json!({"source": "gpsd"}),
                "platform-gnss-waiting",
            ),
            ("fix", fix(), "Fix:"),
            (
                "error",
                json!({"source": "gpsd", "reason": "gnss-link-lost", "detail": "gpsd closed"}),
                "platform-gnss-reason-link-lost",
            ),
        ] {
            let h = sync_harness(theme, l, loaded(gnss(state, &extra), state == "fix"));
            let probe = if words.starts_with("platform") {
                l.t(words)
            } else if l == Language::English {
                "Last fix:"
            } else {
                "Letzter Fix:"
            };
            assert!(shown(&h, probe), "{state}: {probe}");
            inside(&h, state);
        }
        // A receiver that lost its link keeps the last fix and says how old it is.
        let mut stale = fix();
        stale["fixAgeS"] = json!(95.0);
        stale["reason"] = json!("gnss-link-lost");
        let h = sync_harness(theme, l, loaded(gnss("error", &stale), false));
        assert!(shown(&h, "1 min 35 s"));
        // The clock after a sync shows its offset.
        let h = sync_harness(theme, l, loaded(gnss("off", &json!({})), true));
        assert!(shown(
            &h,
            if l == Language::German {
                "+118,4"
            } else {
                "+118.4"
            }
        ));
        inside(&h, "time offset");
        // An error on any part stays on that part.
        let mut panel = site_sync::Panel::default();
        panel.set_loaded(
            Err("site down".into()),
            Err("gnss down".into()),
            Err("time down".into()),
        );
        let h = sync_harness(theme, l, panel);
        for text in ["site down", "gnss down", "time down"] {
            assert!(shown(&h, text));
        }
        inside(&h, "site errors");
    });
}

#[test]
fn only_sources_that_exist_are_offered() {
    each(|theme, language| {
        let l = language;
        let h = sync_harness(theme, l, loaded(gnss("off", &json!({})), false));
        assert!(!shown(&h, l.t("platform-site-use-gnss")));
        assert!(!shown(&h, l.t("platform-time-from-gnss")));
        assert!(!shown(&h, l.t("platform-gnss-title")));
        let h = sync_harness(theme, l, loaded(gnss("fix", &fix()), false));
        assert!(shown(&h, l.t("platform-site-use-gnss")));
    });
}

#[test]
fn planetarium_site_source_is_sent() {
    each(|theme, language| {
        let l = language;
        let mut h = sync_harness(theme, l, loaded(gnss("off", &json!({})), false));
        press(&mut h, l.t("platform-site-use-planetarium"));
        assert!(matches!(
            h.state().1.last(),
            Some(site_sync::Action::Site(r)) if r.source == ferrosky_proto::SiteSyncSource::Planetarium
        ));
    });
}

#[test]
fn far_move_and_forced_time_sync_ask_first() {
    each(|theme, language| {
        let l = language;
        let mut panel = loaded(gnss("fix", &fix()), false);
        // The daemon refuses a far move: the answer becomes the question.
        let request = Box::new(SiteSyncRequest {
            source: ferrosky_proto::SiteSyncSource::Device,
            latitude_deg: Some(10.0),
            longitude_deg: Some(100.0),
            elevation_m: None,
            timeout_s: None,
            planetarium: None,
            confirm: false,
        });
        panel.apply(site_sync::Update::Site(
            request,
            Err(Failure::FarMove {
                distance_km: 9_432.5,
                limit_km: 10.0,
            }),
        ));
        let mut h = sync_harness(theme, l, panel);
        assert!(shown(&h, l.t("platform-far-title")));
        assert!(shown(
            &h,
            if l == Language::German {
                "9432,5"
            } else {
                "9432.5"
            }
        ));
        assert!(h.get_by_label(l.t("platform-keep-as-is")).is_focused());
        inside(&h, "far move dialog");
        h.key_press(egui::Key::Escape);
        h.run_steps(4);
        assert!(!h.state().0.asking());
        assert!(
            h.state()
                .1
                .iter()
                .all(|a| !matches!(a, site_sync::Action::Site(_)))
        );
        h.state_mut().0.ask_far_move(9_432.5, 10.0);
        h.run_steps(4);
        press(&mut h, l.t("platform-far-apply"));
        let Some(site_sync::Action::Site(request)) = h.state().1.last().cloned() else {
            panic!("the confirmed move is sent");
        };
        assert!(request.confirm);

        // A clock sync during an exposure asks before it is forced.
        let mut h = sync_harness(theme, l, loaded(gnss("off", &json!({})), false));
        press(&mut h, l.t("platform-time-from-device"));
        assert_eq!(
            h.state().1.last(),
            Some(&site_sync::Action::Time {
                source: TimeSyncSource::Client,
                force: false
            })
        );
        h.state_mut().0.apply(site_sync::Update::Time(
            TimeSyncSource::Client,
            Err(Failure::TimeBusy),
        ));
        h.run_steps(4);
        assert!(shown(&h, l.t("platform-force-title")));
        press(&mut h, l.t("platform-force-apply"));
        assert_eq!(
            h.state().1.last(),
            Some(&site_sync::Action::Time {
                source: TimeSyncSource::Client,
                force: true
            })
        );
    });
}

#[test]
fn a_wrong_clock_of_the_daemon_is_said_on_every_page() {
    each(|theme, language| {
        let l = language;
        let days = l.decimal(10.0, 0);
        let notice = |offset_s: i64| {
            let mut time = system_time(false);
            time.utc.0 = jiff::Timestamp::now() + jiff::SignedDuration::from_secs(offset_s);
            let mut panel = site_sync::Panel::default();
            panel.apply(site_sync::Update::Loaded {
                site: Ok(site()),
                gnss: Ok(gnss("off", &json!({}))),
                time: Ok(time),
            });
            harness(theme, l, (panel, Vec::new()), |ui, (panel, actions), l| {
                actions.extend(panel.clock_notice(ui, l));
            })
        };
        // The first frame asks for the time; a small difference stays quiet.
        let mut h: Harness<'_, Sync> = notice(30);
        assert!(matches!(h.state().1.first(), Some(site_sync::Action::Load)));
        assert!(!shown(&h, "Ferrosky"));

        h = notice(-864_000);
        assert!(shown(
            &h,
            &crate::i18n::tr!(l, "platform-clock-days", n = days)
        ));
        inside(&h, "clock notice");
    });
}

#[test]
fn site_and_time_results_are_in_words() {
    each(|theme, language| {
        let l = language;
        let mut panel = loaded(gnss("fix", &fix()), false);
        let moved: SiteSyncResult = serde_json::from_value(json!({"source": "gnss",
            "distanceKm": 3.25, "latitudeDeg": 48.13743, "longitudeDeg": 11.57549,
            "elevationM": 519.6, "etag": "\"x\"", "changed": true}))
        .unwrap();
        panel.set_site_result(Ok(moved));
        let result: TimeSyncResult = serde_json::from_value(json!({"applied": "offset",
            "source": "client", "deltaS": 118.4, "offsetS": 118.4,
            "utc": timestamp("2026-12-21T01:02:03Z"),
            "fallbackReason": "clock-set-not-permitted"}))
        .unwrap();
        panel.set_time_result(Ok(result));
        let mut h = sync_harness(theme, l, panel);
        assert!(shown(&h, l.t("platform-time-fallback")));
        assert!(!disabled(&h, l.t("platform-time-from-gnss")));
        press(&mut h, l.t("platform-time-from-gnss"));
        assert!(matches!(
            h.state().1.last(),
            Some(site_sync::Action::Time {
                source: TimeSyncSource::Gnss,
                ..
            })
        ));
        inside(&h, "results");
        let mut panel = loaded(gnss("off", &json!({})), false);
        panel.set_site_result(Err("No GNSS receiver is configured.".into()));
        panel.set_time_result(Err("The daemon refused.".into()));
        let h = sync_harness(theme, l, panel);
        assert!(shown(&h, "No GNSS receiver is configured."));
        assert!(shown(&h, "The daemon refused."));
    });
}

#[test]
fn problems_become_sync_failures() {
    let problem = |reason: &str, extensions: &Value| {
        let mut problem =
            ferrosky_proto::Problem::new(ferrosky_proto::ProblemCode::ResourceBusy, "x")
                .with_reason(reason, []);
        problem
            .extensions
            .extend(extensions.as_object().unwrap().clone());
        ferrosky_client::ClientError::Problem(problem)
    };
    assert_eq!(
        Failure::of(&problem(
            "site-far-move-unconfirmed",
            &json!({"distanceKm": 12.5, "confirmDistanceKm": 10.0})
        )),
        Failure::FarMove {
            distance_km: 12.5,
            limit_km: 10.0
        }
    );
    assert_eq!(
        Failure::of(&problem("time-sync-busy", &json!({}))),
        Failure::TimeBusy
    );
    assert!(matches!(
        Failure::of(&problem("gnss-no-fix", &json!({}))),
        Failure::Text(_)
    ));
    assert_eq!(
        site_sync::program_of("cartesDuCiel"),
        Some(ferrosky_proto::PlanetariumSource::CartesDuCiel)
    );
    assert_eq!(site_sync::program_of("skytechx"), None);
}

// ---------------------------------------------------------------------------------------------
// Planetarium target

pub(crate) fn planetarium_target(extra: &Value) -> PlanetariumTargetDto {
    let mut value = json!({"source": "stellarium", "coordinates": {"raDeg": 83.82,
        "decDeg": -5.39, "epoch": "j2000"}, "canGetRotation": true});
    value
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    serde_json::from_value(value).unwrap()
}

type Pl = (planetarium::Panel, Vec<planetarium::Action>, bool);

fn planetarium_harness(
    theme: Theme,
    language: Language,
    panel: planetarium::Panel,
    ready: bool,
) -> Harness<'static, Pl> {
    harness(
        theme,
        language,
        (panel, Vec::new(), ready),
        |ui, (panel, actions, ready), language| {
            let programs = ["stellarium".to_owned(), "cartesDuCiel".to_owned()];
            actions.extend(panel.show(ui, language, *ready, &programs));
        },
    )
}

#[test]
fn planetarium_card_shows_every_state() {
    each(|theme, language| {
        let l = language;
        // Idle: the button asks, and it is off without a connection.
        let mut h = planetarium_harness(theme, l, planetarium::Panel::default(), true);
        press(&mut h, l.t("platform-planetarium-get"));
        assert_eq!(h.state().1.last(), Some(&planetarium::Action(None)));
        assert!(shown(&h, l.t("platform-planetarium-asking")));
        let h = planetarium_harness(theme, l, planetarium::Panel::default(), false);
        assert!(disabled(&h, l.t("platform-planetarium-get")));
        // A selected object with a catalogue match and a rotation.
        let mut panel = planetarium::Panel::default();
        panel.set_target(planetarium_target(
            &json!({"name": "M 42", "rotationDeg": 23.5,
            "catalogObjectId": "M42", "catalogObjectName": "Orion Nebula",
            "catalogSeparationArcmin": 0.3}),
        ));
        let h = planetarium_harness(theme, l, panel, true);
        assert!(shown(&h, "M42, Orion Nebula"));
        assert!(shown(&h, &l.decimal(23.5, 1)));
        inside(&h, "planetarium target");
        // The centre of the chart: no name, no frame, no match.
        let mut panel = planetarium::Panel::default();
        panel.set_target(planetarium_target(&json!({})));
        let h = planetarium_harness(theme, l, panel, true);
        assert!(shown(&h, l.t("platform-planetarium-centre")));
        assert!(shown(&h, l.t("platform-planetarium-no-frame")));
        assert!(shown(&h, l.t("platform-planetarium-no-match")));
        // A program that cannot report a rotation.
        let mut panel = planetarium::Panel::default();
        panel.set_target(planetarium_target(
            &json!({"canGetRotation": false, "name": "Vega"}),
        ));
        let h = planetarium_harness(theme, l, panel, true);
        assert!(shown(&h, l.t("platform-planetarium-no-rotation")));
        // Loading and errors.
        let mut panel = planetarium::Panel::default();
        panel.set_loading();
        let h = planetarium_harness(theme, l, panel, true);
        assert!(shown(&h, l.t("platform-planetarium-asking")));
        assert!(disabled(&h, l.t("platform-planetarium-get")));
        let mut panel = planetarium::Panel::default();
        panel.set_failed("Nothing is selected in the planetarium.");
        let h = planetarium_harness(theme, l, panel, true);
        assert!(shown(&h, "Nothing is selected"));
        inside(&h, "planetarium error");
    });
}

#[test]
fn planetarium_target_becomes_a_selection() {
    let mut panel = planetarium::Panel::default();
    assert!(panel.selection().is_none());
    panel.set_target(planetarium_target(
        &json!({"name": "M 42", "rotationDeg": 12.0}),
    ));
    let selection = panel.selection().unwrap();
    assert_eq!(selection.name, "M 42");
    assert_eq!(selection.rotation_deg, Some(12.0));
    // A chart centre takes the catalogue name, else its coordinates.
    panel.set_target(planetarium_target(
        &json!({"catalogObjectName": "Orion Nebula"}),
    ));
    assert_eq!(panel.selection().unwrap().name, "Orion Nebula");
    panel.set_target(planetarium_target(&json!({})));
    assert!(panel.selection().unwrap().name.starts_with("RA 05h"));
    assert!(panel.has_target());
}

// ---------------------------------------------------------------------------------------------
// Live stack

pub(crate) fn session(id: u128, state: &str, filter: &str, frames: u32, channels: u8) -> Value {
    json!({"id": Uuid::from_u128(id), "target": "M 42", "filter": filter, "state": state,
        "binning": 2, "combine": "mean", "kappa": 3.0, "frames": frames, "rejectedFrames": 2,
        "rejectedSamples": 0, "width": if frames > 0 { json!(1500) } else { Value::Null },
        "height": if frames > 0 { json!(1000) } else { Value::Null },
        "channels": channels, "memoryBytes": 36_000_000,
        "startedAt": timestamp("2026-12-21T01:00:00Z"),
        "masters": {"bias": false, "dark": false, "flat": false}})
}

#[allow(clippy::needless_pass_by_value)] // reads like the other fixtures
pub(crate) fn list(items: Vec<Value>) -> LivestackSessionList {
    serde_json::from_value(json!({"items": items, "memoryBudgetBytes": 536_870_912_u64,
        "memoryUsedBytes": 72_000_000, "droppedFrames": 3}))
    .unwrap()
}

type Live = (livestack::Panel, Vec<livestack::Action>);

fn live_harness(
    theme: Theme,
    language: Language,
    panel: livestack::Panel,
) -> Harness<'static, Live> {
    harness(
        theme,
        language,
        (panel, Vec::new()),
        |ui, (panel, actions), language| {
            let tokens = crate::theme::tokens(ui.ctx());
            actions.extend(panel.show(ui, language, true, &tokens));
        },
    )
}

pub(crate) fn picture() -> egui::ColorImage {
    egui::ColorImage::filled([300, 200], egui::Color32::from_gray(90))
}

#[test]
fn live_stack_shows_every_state() {
    each(|theme, language| {
        let l = language;
        let mut panel = livestack::Panel::default();
        panel.set_loading();
        let h = live_harness(theme, l, panel);
        assert!(shown(&h, l.t("platform-loading")));
        // A fresh panel lists the sessions first.
        let h = live_harness(theme, l, livestack::Panel::default());
        assert!(matches!(h.state().1.first(), Some(livestack::Action::List)));
        let mut panel = livestack::Panel::default();
        panel.set_failed("The daemon did not answer.");
        let h = live_harness(theme, l, panel);
        assert!(shown(&h, "The daemon did not answer."));
        // No session: the start form is the way on.
        let mut panel = livestack::Panel::default();
        panel.set_list(list(vec![]));
        let h = live_harness(theme, l, panel);
        assert!(shown(&h, l.t("platform-live-none")));
        assert!(shown(&h, l.t("platform-live-start")));
        inside(&h, "live empty");
        // A waiting session has no preview yet.
        let mut panel = livestack::Panel::default();
        panel.set_list(list(vec![session(1, "waiting", "L", 0, 1)]));
        let h = live_harness(theme, l, panel);
        assert!(shown(&h, l.t("platform-live-no-stack")));
        // Running sessions with a preview and counters.
        let mut panel = livestack::Panel::default();
        panel.set_list(list(vec![
            session(1, "running", "L", 24, 1),
            session(2, "stopped", "Ha", 12, 1),
            session(3, "failed", "OIII", 0, 1),
        ]));
        let ctx = egui::Context::default();
        panel.set_preview(&ctx, picture());
        let h = live_harness(theme, l, panel);
        assert!(shown(&h, l.t("platform-live-save")));
        inside(&h, "live data");
    });
}

#[test]
fn live_stack_buttons_ask_before_they_free_memory() {
    each(|theme, language| {
        let l = language;
        let mut panel = livestack::Panel::default();
        panel.set_list(list(vec![
            session(1, "running", "L", 24, 1),
            session(2, "stopped", "Ha", 12, 1),
        ]));
        let mut h = live_harness(theme, l, panel);
        press(&mut h, l.t("platform-live-stop"));
        assert!(h.state().0.asking());
        assert!(shown(&h, l.t("platform-live-stop-body")));
        assert!(
            h.get_by_label(l.t("platform-live-keep-running"))
                .is_focused()
        );
        inside(&h, "stop dialog");
        h.key_press(egui::Key::Escape);
        h.run_steps(4);
        assert!(!h.state().0.asking());
        assert!(
            h.state()
                .1
                .iter()
                .all(|a| !matches!(a, livestack::Action::Stop(_)))
        );
        h.state_mut().0.ask_stop();
        h.run_steps(4);
        // The dialog's button is the last one with this name.
        press_last(&mut h, l.t("platform-live-stop"));
        assert!(matches!(
            h.state().1.last(),
            Some(livestack::Action::Stop(id)) if *id == Uuid::from_u128(1)
        ));
        h.state_mut().0.apply(
            &egui::Context::default(),
            livestack::Update::Changed(Ok((Done::Stopped, Some(Uuid::from_u128(1))))),
        );
        h.run_steps(4);
        assert!(shown(&h, l.t("platform-live-stopped-note")));
    });
}

#[test]
fn live_stack_saves_and_reports() {
    each(|theme, language| {
        let l = language;
        let mut panel = livestack::Panel::default();
        panel.set_list(list(vec![session(1, "running", "L", 24, 1)]));
        let mut h = live_harness(theme, l, panel);
        press(&mut h, l.t("platform-live-save"));
        assert!(matches!(
            h.state().1.last(),
            Some(livestack::Action::Save(_))
        ));
        assert!(shown(&h, l.t("platform-working")));
        h.state_mut().0.set_note(Ok(Done::Saved {
            images: 1,
            frames: 24,
        }));
        h.run_steps(4);
        assert!(shown(&h, "24"));
        h.state_mut()
            .0
            .set_note(Err("The live-stack memory is full.".into()));
        h.run_steps(4);
        assert!(shown(&h, "memory is full"));
        inside(&h, "live note");
    });
}

#[test]
fn live_stack_composite_needs_two_mono_stacks() {
    each(|theme, language| {
        let l = language;
        let mut panel = livestack::Panel::default();
        panel.set_list(list(vec![session(1, "running", "R", 5, 1)]));
        let h = live_harness(theme, l, panel);
        assert!(shown(&h, l.t("platform-live-composite-need")));
        let mut panel = livestack::Panel::default();
        panel.set_list(list(vec![
            session(1, "running", "R", 5, 1),
            session(2, "running", "G", 5, 1),
            session(3, "running", "RGB", 5, 3),
        ]));
        let h = live_harness(theme, l, panel);
        assert!(disabled(&h, l.t("platform-live-composite-build")));
        inside(&h, "composite");
    });
}

pub(crate) fn capabilities(fields: &Value) -> ferrosky_proto::platform::SystemCapabilitiesDto {
    let mut value = json!({"simulatorEnabled": true, "alpacaEnabled": false, "ascomEnabled": false,
        "tlsEnabled": false, "mdnsEnabled": false, "systemMetricsSupported": true,
        "serialPortsSupported": true});
    value
        .as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    serde_json::from_value(value).unwrap()
}

#[test]
fn live_stack_is_hidden_without_the_capability() {
    let mut features = Features::default();
    assert!(!features.livestack(), "unknown daemon: no panel");
    features.set(capabilities(&json!({"livestackAvailable": false})));
    assert!(!features.livestack(), "an older daemon has no live stack");
    // A capability document without the field at all (a daemon from before wave 6).
    features.set(capabilities(&json!({})));
    assert!(!features.livestack());
    assert!(features.notification_kinds().is_empty() && features.planetariums().is_empty());
    features.set(capabilities(&json!({"livestackAvailable": true,
        "notificationChannels": ["ntfy"], "planetariumSources": ["stellarium"]})));
    assert!(features.livestack());
    assert_eq!(features.notification_kinds(), ["ntfy"]);
    assert_eq!(features.planetariums(), ["stellarium"]);
}

// ---------------------------------------------------------------------------------------------
// MCP address

#[test]
fn mcp_page_stays_inside_the_window_in_every_state() {
    each(|theme, language| {
        for (name, panel) in super::mcp::examples() {
            let h = harness(theme, language, panel, |ui, panel, language| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    panel.show(ui, language, true, "http://astropi.local:7420/");
                });
            });
            inside(&h, name);
        }
    });
}

#[test]
fn mcp_page_switches_and_copies() {
    let language = Language::English;
    let examples = super::mcp::examples();
    let panel = |wanted: &str| {
        let mut all = super::mcp::examples();
        let at = examples.iter().position(|(name, _)| *name == wanted);
        (all.swap_remove(at.unwrap()).1, Vec::new())
    };
    let draw = |ui: &mut egui::Ui,
                (panel, actions): &mut (mcp::Panel, Vec<mcp::Action>),
                language: Language| {
        egui::ScrollArea::vertical().show(ui, |ui| {
            actions.extend(panel.show(ui, language, true, "http://astropi.local:7420/"));
        });
    };
    let mut h = harness(Theme::Dark, language, panel("mcp-off"), draw);
    assert!(
        !shown(&h, "--client claude"),
        "nothing to connect while off"
    );
    press(&mut h, language.t("platform-mcp-turn-on"));
    assert_eq!(
        h.state().1.last(),
        Some(&mcp::Action::Set(ferrosky_proto::McpServerRequest {
            enabled: Some(true),
            ..Default::default()
        }))
    );
    let mut h = harness(Theme::Dark, language, panel("mcp-on"), draw);
    assert!(shown(&h, "--client claude --url http://astropi.local:7420"));
    press(&mut h, language.t("platform-mcp-tools-sequencer"));
    assert_eq!(
        h.state().1.last(),
        Some(&mcp::Action::Set(ferrosky_proto::McpServerRequest {
            toolsets: Some(vec![ferrosky_proto::McpToolset::Sequencer]),
            ..Default::default()
        }))
    );
    let mut h = harness(Theme::Dark, language, panel("mcp-on"), draw);
    press(&mut h, language.t("platform-mcp-copy-address"));
    assert!(shown(&h, language.t("platform-copied")));
}

type PluginPage = (
    crate::plugins::manager::Manager,
    Vec<crate::plugins::manager::Action>,
);

fn plugin_page(ui: &mut egui::Ui, (page, actions): &mut PluginPage, language: Language) {
    egui::ScrollArea::vertical().show(ui, |ui| actions.extend(page.show(ui, language, true)));
}

#[test]
fn plugin_page_stays_inside_the_window_in_every_state() {
    each(|theme, language| {
        for (name, page) in crate::plugins::manager::tests::examples() {
            let h = harness(theme, language, (page, Vec::new()), plugin_page);
            inside(&h, name);
        }
    });
}

#[test]
fn plugin_page_changes_plugins() {
    use crate::plugins::manager::{Action, Change, tests::examples};
    let language = Language::English;
    let open = |wanted: &str| {
        let (_, page) = examples().into_iter().find(|(n, _)| *n == wanted).unwrap();
        harness(Theme::Dark, language, (page, Vec::new()), plugin_page)
    };
    let id = || "star-counter".to_owned();
    let mut h = open("plugins-running");
    press(&mut h, "Update: Star counter");
    assert_eq!(h.state().1, [Action::Change(Change::Update(id()))]);
    // One change at a time.
    assert!(shown(&h, language.t("plugins-installing")));

    let mut h = open("plugins-running");
    press(&mut h, "Turn off: Star counter");
    assert_eq!(h.state().1, [Action::Change(Change::Disable(id()))]);

    let mut h = open("plugins-running");
    press(&mut h, "Install version 0.3.0: sky-quality");
    assert_eq!(
        h.state().1,
        [Action::Change(Change::Install("sky-quality".into()))]
    );

    // Removing asks first.
    let mut h = open("plugins-details");
    press(&mut h, language.t("plugins-remove"));
    assert_eq!(h.state().1.len(), 0);
    assert!(shown(&h, "Remove Star counter?"));

    // An unknown plugin needs the key of its author.
    let mut h = open("plugins-file-unlisted");
    press(&mut h, language.t("plugins-install"));
    assert_eq!(h.state().1.len(), 0, "no key, no installation");
    assert!(shown(&h, language.t("plugins-unlisted-warning")));
    let mut h = open("plugins-file-update");
    h.get_by_label(language.t("plugins-update")).scroll_to_me();
    h.run_steps(4);
    press(&mut h, language.t("plugins-update"));
    assert!(matches!(
        h.state().1.as_slice(),
        [Action::Change(Change::Upload(_))]
    ));
}

#[test]
fn update_page_stays_inside_the_window_in_every_state() {
    use super::update::{Link, examples};
    each(|theme, language| {
        for local in [true, false] {
            for (name, panel) in examples() {
                let h = harness(theme, language, panel, move |ui, panel, language| {
                    let link = Link {
                        connected: true,
                        local,
                        busy: false,
                    };
                    egui::ScrollArea::vertical().show(ui, |ui| panel.show(ui, language, link));
                });
                inside(&h, name);
            }
        }
    });
}

#[test]
fn instances_page_stays_inside_the_window_in_every_state() {
    each(|theme, language| {
        for (name, panel) in super::instances::examples() {
            let h = harness(theme, language, panel, |ui, panel, language| {
                panel.show(ui, language, true);
            });
            inside(&h, name);
        }
    });
}

#[test]
fn web_page_stays_inside_the_window_in_every_state() {
    each(|theme, language| {
        for (name, panel) in super::web::examples() {
            let h = harness(theme, language, panel, |ui, panel, language| {
                panel.show(ui, language, true, true);
            });
            inside(&h, name);
        }
    });
}
