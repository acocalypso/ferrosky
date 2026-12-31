// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The night reports in all themes and both languages, narrow and wide, without a daemon.

use super::*;
use crate::test_window::BuildCtx as _;
use egui_kittest::{
    Harness,
    kittest::{NodeT as _, Queryable as _},
};
use serde_json::{Value, json};

const NARROW: egui::Vec2 = egui::vec2(810.0, 550.0);
const THEMES: [Theme; 3] = [Theme::Day, Theme::Dark, Theme::Night];
const LANGUAGES: [Language; 2] = [Language::English, Language::German];

type Bench = (Panel, Vec<Request>);

/// `minutes` after the start of the night.
fn at(minutes: i64) -> String {
    let start: jiff::Timestamp = "2026-12-24T17:00:00Z".parse().unwrap();
    (start + jiff::SignedDuration::from_mins(minutes)).to_string()
}

fn range(median: f64) -> Value {
    json!({"min": median * 0.9, "max": median * 1.4, "median": median, "variation": 0.08})
}

fn target(first: i64, last: i64) -> Value {
    let altitude: Vec<Value> = (0..=36)
        .map(|n| {
            let minutes = n * 15;
            let hours = minutes as f64 / 60.0;
            json!({"at": at(minutes), "targetDeg": 20.0 + 55.0 * (hours / 9.0 * 3.1).sin(),
                "moonDeg": -10.0 + 6.0 * hours})
        })
        .collect();
    json!({"firstAt": at(first), "lastAt": at(last), "raDeg": 83.82, "decDeg": -5.39,
        "positionAngleDeg": 12.0, "quality": {"hfrPx": range(2.1), "fwhmPx": range(4.0),
        "eccentricity": null, "stars": range(900.0), "background": range(820.0),
        "guidingArcsec": range(0.6)}, "altitude": altitude, "picture": true,
        "history": [{"reportId": Uuid::from_u128(1), "openedAt": "2026-12-20T17:00:00Z",
        "frames": 40, "exposureS": 12000.0, "medianHfrPx": 2.4}],
        "totalExposureS": 30_000.0, "totalByFilter": {"Ha": 20_000.0, "OIII": 10_000.0}})
}

/// A night of nine hours with two targets.
fn report() -> SessionReport {
    let mut spans = Vec::new();
    let mut frames = Vec::new();
    for n in 0..90_i64 {
        let target = u32::from(n >= 50);
        spans.push(
            json!({"kind": "exposure", "target": target, "from": at(n * 6), "to": at(n * 6 + 5)}),
        );
        let kind = match n {
            20 | 60 => "autofocus",
            49 => "flip",
            50 => "centering",
            70..=74 => "unsafe",
            _ => "other",
        };
        spans.push(json!({"kind": kind, "from": at(n * 6 + 5), "to": at(n * 6 + 6)}));
        let bad = n == 33 || n == 71;
        frames.push(json!({"at": at(n * 6), "target": target,
            "filter": if n % 2 == 0 { "Ha" } else { "OIII" }, "exposureS": 300.0,
            "hfrPx": if bad { 3.4 } else { 2.0 + (n % 7) as f64 / 20.0 },
            "fwhmPx": 4.0, "stars": if n == 71 { 200 } else { 900 - n },
            "background": 800.0 + n as f64, "guidingArcsec": 0.5 + (n % 5) as f64 / 20.0,
            "blurred": bad, "fewStars": n == 71}));
    }
    let filters = json!([
        {"filter": "Ha", "frames": 25, "exposureS": 7500.0, "medianHfrPx": 2.1, "medianStars": 880.0},
        {"filter": "OIII", "frames": 25, "exposureS": 7500.0, "medianHfrPx": 2.2, "medianStars": 860.0}
    ]);
    serde_json::from_value(json!({
        "id": Uuid::from_u128(9), "openedAt": at(0), "closedAt": at(540),
        "closeReason": "sequenceFinished", "sequenceRuns": 1, "sequenceError": null,
        "totals": {"images": 90, "lights": 90, "exposureS": 27_000.0, "medianHfrPx": 2.15,
            "medianStars": 870.0, "frameTypes": {"light": 90}},
        "targets": [
            {"name": "M 42", "frames": 50, "exposureS": 15_000.0, "filters": filters},
            {"name": "IC 1396, Elefantenrüsselnebel im Kepheus, Mosaikfeld 2 von 4",
                "frames": 40, "exposureS": 12_000.0, "filters": filters}
        ],
        "guiding": {"steps": 9000, "rmsRa": 0.4, "rmsDec": 0.45, "rmsTotal": 0.6,
            "unit": "arcsec", "starLost": 1},
        "autofocus": {"runs": 2, "failed": 1},
        "flips": {"started": 1, "finished": 1, "failed": 0},
        "safety": {"unsafeEvents": 1, "devicesLost": 0, "saveFailures": 0, "jobFailures": 0},
        "timeline": [
            {"at": at(299), "kind": "flip", "text": "Meridian flip finished"},
            {"at": at(425), "kind": "safetyUnsafe", "text": "Clouds"}
        ],
        "lastImageId": null,
        "details": {"profile": "Balcony", "utcOffsetMin": 60,
            "devices": [{"kind": "camera", "name": "ZWO ASI533MM Pro"},
                {"kind": "mount", "name": "HEQ5 Pro"}],
            "time": [
                {"kind": "exposure", "seconds": 27_000.0, "count": 90},
                {"kind": "other", "seconds": 4_860.0, "count": 0},
                {"kind": "unsafe", "seconds": 300.0, "count": 1},
                {"kind": "autofocus", "seconds": 120.0, "count": 2},
                {"kind": "flip", "seconds": 60.0, "count": 1},
                {"kind": "centering", "seconds": 60.0, "count": 1}
            ],
            "yieldShare": 0.84, "spans": spans, "frames": frames,
            "autofocus": [{"at": at(126), "position": 5120.0, "value": 2.0, "rSquared": 0.99}],
            "quality": {"hfrPx": range(2.1), "fwhmPx": range(4.0), "eccentricity": null,
                "stars": range(870.0), "background": range(820.0), "guidingArcsec": range(0.6)},
            "targets": [target(0, 299), target(300, 539)]}
    }))
    .unwrap()
}

fn summary(report: &SessionReport) -> ReportSummary {
    serde_json::from_value(json!({"id": report.id, "openedAt": report.opened_at,
        "closedAt": report.closed_at, "closeReason": report.close_reason, "images": 90,
        "exposureS": 27_000.0, "targets": report.targets.iter().map(|t| &t.name).collect::<Vec<_>>()}))
    .unwrap()
}

/// A panel with that night and an older one in the list.
fn panel(report: SessionReport, sends: bool) -> Panel {
    let mut older = summary(&report);
    older.id = Uuid::from_u128(8);
    let mut panel = Panel {
        open: true,
        ..Panel::default()
    };
    panel.apply(Reply::List(Ok((vec![summary(&report), older], sends))));
    let picture = egui::ColorImage::new(
        [600, 400],
        (0..240_000)
            .map(|n: usize| egui::Color32::from_gray((n % 251) as u8 / 2))
            .collect(),
    );
    let pictures = report.targets.iter().map(|_| Some(picture.clone()));
    let pictures = pictures.collect();
    let night = Night { report, pictures };
    panel.apply(Reply::Opened(night.report.id, Ok(Box::new(night))));
    panel
}

fn harness(
    theme: Theme,
    language: Language,
    size: egui::Vec2,
    panel: Panel,
) -> Harness<'static, Bench> {
    let mut first = true;
    let mut h = Harness::builder().with_size(size).build_ctx_state(
        move |ctx, (panel, sent): &mut Bench| {
            if std::mem::take(&mut first) {
                theme.apply(ctx);
                ctx.request_repaint();
            } else {
                egui::CentralPanel::default().show(&mut crate::test_window::root(ctx), |ui| {
                    sent.extend(panel.show(ui, theme, language));
                });
            }
        },
        (panel, Vec::new()),
    );
    h.run_steps(6);
    h
}

fn shown(h: &Harness<'_, Bench>, text: &str) -> bool {
    h.query_all_by_label_contains(text).next().is_some()
}

fn press(h: &mut Harness<'_, Bench>, label: &str) {
    h.get_all_by_label(label).last().unwrap().click();
    h.run_steps(4);
}

#[test]
fn a_night_fits_the_window_in_every_theme_and_language() {
    for theme in THEMES {
        for l in LANGUAGES {
            let h = harness(theme, l, NARROW, panel(report(), true));
            for text in [
                "nights-save",
                "nights-course",
                "nights-suspects",
                "nights-why-both",
                "nights-events",
                "nights-use-unsafe",
            ] {
                assert!(shown(&h, l.t(text)), "{text}");
            }
            assert!(shown(&h, "M 42") && shown(&h, "HEQ5 Pro"));
            for node in h.root().children_recursive() {
                let node = node.accesskit_node();
                // Table cells scroll sideways in their own area.
                if node.role() == egui::accesskit::Role::Button
                    && let Some(rect) = node.bounding_box()
                {
                    assert!(rect.x1 <= f64::from(NARROW.x) + 1.0, "{:?}", node.label());
                }
            }
        }
    }
}

#[test]
fn an_old_report_and_an_empty_list_say_so() {
    let l = Language::German;
    let mut old = report();
    old.details = None;
    let h = harness(Theme::Dark, l, NARROW, panel(old, false));
    assert!(shown(&h, l.t("nights-old")));
    assert!(
        shown(&h, l.t("platform-report-send-needs")),
        "why it cannot be sent"
    );
    let mut empty = Panel::default();
    empty.apply(Reply::List(Ok((Vec::new(), false))));
    let h = harness(Theme::Dark, l, NARROW, empty);
    assert!(shown(&h, l.t("nights-empty")));
    assert!(h.state().1.is_empty());
}

#[test]
fn the_list_is_read_first_and_then_its_newest_night() {
    let l = Language::English;
    let mut h = harness(Theme::Dark, l, NARROW, Panel::default());
    assert!(matches!(h.state().1[..], [Request::List]));
    let list = vec![summary(&report())];
    h.state_mut().0.apply(Reply::List(Ok((list, true))));
    h.run_steps(4);
    assert!(matches!(h.state().1[1..], [Request::Open(id)] if id == Uuid::from_u128(9)));
    // A failed request is not repeated by itself.
    h.state_mut()
        .0
        .apply(Reply::Opened(Uuid::from_u128(9), Err("gone".to_owned())));
    h.run_steps(4);
    assert_eq!(h.state().1.len(), 2);
    press(&mut h, l.t("nights-retry"));
    assert!(matches!(h.state().1.last(), Some(Request::List)));
}

#[test]
fn deleting_asks_first_and_the_next_night_follows() {
    let l = Language::English;
    let mut h = harness(Theme::Dark, l, NARROW, panel(report(), true));
    press(&mut h, l.t("nights-delete"));
    assert!(h.state().1.is_empty(), "nothing is sent yet");
    assert!(h.get_by_label(l.t("nights-keep")).is_focused());
    press(&mut h, l.t("nights-delete"));
    let id = Uuid::from_u128(9);
    assert!(matches!(h.state().1[..], [Request::Delete(sent)] if sent == id));
    h.state_mut().0.apply(Reply::Deleted(id, Ok(())));
    assert_eq!(h.state().0.chosen, Some(Uuid::from_u128(8)));
}

/// Run with `FERROSKY_NIGHT_SCREENSHOTS=<dir>` and a GPU adapter.
#[test]
#[ignore = "requires a GPU adapter and FERROSKY_NIGHT_SCREENSHOTS"]
fn pictures_of_a_night() {
    let output = PathBuf::from(
        std::env::var_os("FERROSKY_NIGHT_SCREENSHOTS").expect("set FERROSKY_NIGHT_SCREENSHOTS"),
    );
    std::fs::create_dir_all(&output).unwrap();
    for (theme, l, size, name) in [
        (Theme::Dark, Language::German, NARROW, "dark-narrow"),
        (
            Theme::Day,
            Language::German,
            egui::vec2(1900.0, 2400.0),
            "day-wide",
        ),
        (
            Theme::Night,
            Language::German,
            egui::vec2(1100.0, 3000.0),
            "night-long",
        ),
        (
            Theme::Dark,
            Language::English,
            egui::vec2(810.0, 3600.0),
            "dark-long",
        ),
    ] {
        let mut h = harness(theme, l, size, panel(report(), true));
        let image = h.render().unwrap();
        image.save(output.join(format!("{name}.png"))).unwrap();
    }
}
