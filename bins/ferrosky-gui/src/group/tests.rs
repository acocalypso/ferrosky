// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Every state of the Group view in Day, Dark and Night at 810x550 and 1280x720, in both
//! languages. Set `FERROSKY_GROUP_SCREENSHOTS` to a directory (with a GPU adapter) to also
//! render PNGs and check that Night paints red only.

use super::{Panel, Request, View, banner, banner_text, chip, kind_label};
use crate::test_window::BuildCtx;
use crate::theme::{Theme, components::Status};
use crate::ui_preferences::Language;
use eframe::egui;
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
    wgpu::{WgpuTestRenderer, create_render_state, default_wgpu_setup},
};
use ferrosky_proto::coord::CoordinationDto;
use serde_json::{Value, json};

/// 2027-01-15T08:00:00Z, the clock of every fixture.
const BASE_S: i64 = 1_800_000_000;
/// "Now" is 100 s after the base.
const NOW_S: i64 = BASE_S + 100;
const THEMES: [Theme; 3] = [Theme::Day, Theme::Dark, Theme::Night];
const SIZES: [(f32, f32); 3] = [(1280.0, 720.0), (810.0, 550.0), (800.0, 480.0)];
const LANGUAGES: [Language; 2] = [Language::English, Language::German];

fn ts(offset_s: i64) -> String {
    let at = offset_s.clamp(0, 3599);
    format!("2027-01-15T08:{:02}:{:02}.000Z", at / 60, at % 60)
}

fn id(n: u128) -> String {
    ferrosky_proto::Uuid::from_u128(n).to_string()
}

fn policies(on_leader_lost: &str) -> Value {
    json!({
        "maxWaitS": 60, "prepareTimeoutS": 90, "settleTimeoutS": 60, "coalesceS": 5,
        "onLeaderLost": on_leader_lost, "pauseOnGuidingLost": true, "followTarget": true,
        "followGroupSequence": false, "followerMayMoveMount": false
    })
}

fn peer_link(name: &str, n: u128, link: &str, seen: i64) -> Value {
    json!({"instance": name, "id": id(n), "role": "follower", "link": link, "lastSeenAt": ts(seen)})
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "fixtures take json! literals"
)]
fn request(kind: &str, phase: &str, initiator: &str, peers: Value) -> Value {
    json!({
        "id": id(100), "kind": kind, "initiator": {"instance": initiator, "id": id(1)},
        "phase": phase, "params": {}, "createdAt": ts(95), "deadlineAt": ts(130),
        "executingAt": ts(104), "releasedAt": null, "peers": peers, "mergedWith": [],
        "result": null, "error": null
    })
}

fn hold(n: u128, instance: &str, reason: &str) -> Value {
    json!({"id": id(n), "instance": instance, "reason": reason,
        "createdAt": ts(80), "expiresAt": ts(400)})
}

fn dto(value: &Value) -> CoordinationDto {
    serde_json::from_value(value.clone()).expect("coordination fixture")
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "fixtures take json! literals"
)]
fn base(group: Value, role: &str) -> Value {
    json!({
        "group": group, "role": role, "peers": [], "leaderLink": null, "active": null,
        "queued": [], "holds": [], "policies": policies("pause"), "sharedTarget": null
    })
}

/// One drawn state: a name, the daemon answer and the name of this instance.
struct Case {
    name: &'static str,
    data: Option<CoordinationDto>,
    own: Option<&'static str>,
    /// The Cancel button must be on screen.
    cancel: bool,
    /// Holds this instance may release.
    release: bool,
}

#[allow(clippy::too_many_lines, reason = "one table of fixtures")]
fn cases() -> Vec<Case> {
    let mut leader = base(json!("dual-rig-observatory-north"), "leader");
    leader["peers"] = json!([
        peer_link("rig-b", 2, "up", 98),
        peer_link("rig-c-long-instance-name-for-the-east-pier", 3, "up", 99)
    ]);
    leader["sharedTarget"] = json!({"name": "NGC 7000 North America Nebula", "raDeg": 314.7,
        "decDeg": 44.3, "positionAngleDeg": null, "requestId": id(5)});

    let mut lost = base(json!("dual"), "leader");
    lost["peers"] = json!([peer_link("rig-b", 2, "lost", 70)]);

    let mut follower = base(json!("dual"), "follower");
    follower["leaderLink"] = json!("up");

    let mut follower_lost = base(json!("dual"), "follower");
    follower_lost["leaderLink"] = json!("lost");

    let mut abort = follower_lost.clone();
    abort["policies"] = policies("abort");

    let mut preparing = leader.clone();
    preparing["active"] = request(
        "dither",
        "preparing",
        "rig-a",
        json!([
            {"instance": "rig-a", "role": "leader", "state": "ready", "detail": null},
            {"instance": "rig-b", "role": "follower", "state": "pending", "detail": null},
            {"instance": "rig-c-long-instance-name-for-the-east-pier", "role": "follower",
             "state": "declined", "detail": "finishing an exposure, 12 s left"}
        ]),
    );
    preparing["queued"] = json!([request("park", "requested", "rig-a", json!([]))]);
    preparing["holds"] = json!([hold(7, "rig-b", "autofocus")]);

    let mut executing = leader.clone();
    executing["active"] = request(
        "safetyUnsafe",
        "executing",
        "rig-a",
        json!([
            {"instance": "rig-a", "role": "leader", "state": "ready", "detail": null},
            {"instance": "rig-b", "role": "follower", "state": "late", "detail": null}
        ]),
    );

    let mut follower_barrier = follower.clone();
    follower_barrier["active"] = request(
        "meridianFlip",
        "settling",
        "rig-a",
        json!([{"instance": "rig-b", "role": "follower", "state": "ready", "detail": null}]),
    );

    let mut held = leader.clone();
    held["holds"] = json!([
        hold(8, "rig-a", "plate solve"),
        hold(9, "rig-b", "autofocus")
    ]);

    vec![
        Case {
            name: "standalone",
            data: Some(dto(&base(Value::Null, "standalone"))),
            own: Some("rig-a"),
            cancel: false,
            release: false,
        },
        Case {
            name: "leader-alone",
            data: Some(dto(&base(json!("dual"), "leader"))),
            own: Some("rig-a"),
            cancel: false,
            release: false,
        },
        Case {
            name: "leader-followers",
            data: Some(dto(&leader)),
            own: Some("rig-a"),
            cancel: false,
            release: false,
        },
        Case {
            name: "leader-link-lost",
            data: Some(dto(&lost)),
            own: Some("rig-a"),
            cancel: false,
            release: false,
        },
        Case {
            name: "follower-link-up",
            data: Some(dto(&follower)),
            own: Some("rig-b"),
            cancel: false,
            release: false,
        },
        Case {
            name: "follower-leader-lost-pause",
            data: Some(dto(&follower_lost)),
            own: Some("rig-b"),
            cancel: false,
            release: false,
        },
        Case {
            name: "follower-leader-lost-abort",
            data: Some(dto(&abort)),
            own: Some("rig-b"),
            cancel: false,
            release: false,
        },
        Case {
            name: "barrier-preparing",
            data: Some(dto(&preparing)),
            own: Some("rig-a"),
            cancel: true,
            release: false,
        },
        Case {
            name: "barrier-priority-executing",
            data: Some(dto(&executing)),
            own: Some("rig-a"),
            cancel: true,
            release: false,
        },
        Case {
            name: "follower-barrier-settling",
            data: Some(dto(&follower_barrier)),
            own: Some("rig-b"),
            cancel: true,
            release: false,
        },
        Case {
            name: "hold-active",
            data: Some(dto(&held)),
            own: Some("rig-a"),
            cancel: false,
            release: true,
        },
        Case {
            name: "no-answer",
            data: None,
            own: None,
            cancel: false,
            release: false,
        },
    ]
}

/// What a frame draws.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// The Group tab.
    Panel,
    /// The banner above Sequence and Capture.
    Banner,
}

struct State {
    panel: Panel,
    data: Option<CoordinationDto>,
    own: Option<&'static str>,
    language: Language,
    theme: Theme,
    applied: Option<Theme>,
    mode: Mode,
    online: bool,
    out: Vec<Request>,
}

impl State {
    fn new(case: &Case) -> Self {
        Self {
            panel: Panel::default(),
            data: case.data.clone(),
            own: case.own,
            language: Language::English,
            theme: Theme::Day,
            applied: None,
            mode: Mode::Panel,
            online: case.data.is_some(),
            out: Vec::new(),
        }
    }
}

fn frame(ctx: &egui::Context, state: &mut State) {
    if state.applied != Some(state.theme) {
        state.theme.apply(ctx);
        state.applied = Some(state.theme);
        ctx.request_repaint();
        return;
    }
    let language = state.language;
    let view = View {
        data: state.data.as_ref(),
        own: state.own,
        now_s: NOW_S,
        online: state.online,
    };
    egui::CentralPanel::default().show(&mut crate::test_window::root(ctx), |ui| match state.mode {
        Mode::Panel => {
            if let Some(request) = state.panel.show(ui, &view, language) {
                state.out.push(request);
            }
        }
        Mode::Banner => {
            banner(ui, &view, language);
        }
    });
    if let Some(request) = state.panel.overlay(ctx, &view, language) {
        state.out.push(request);
    }
}

fn harness(case: &Case, shots: bool) -> Harness<'static, State> {
    let mut builder = Harness::builder().with_size(egui::vec2(1280.0, 720.0));
    if shots {
        builder = builder
            .with_render_cursor(false)
            .renderer(WgpuTestRenderer::from_render_state(create_render_state(
                default_wgpu_setup(),
                eframe::egui_wgpu::RendererOptions::PREDICTABLE,
            )));
    }
    builder.build_ctx_state(frame, State::new(case))
}

/// Rectangles of every interactive widget of the last pass, in window coordinates.
fn interactive(h: &Harness<'_, State>) -> Vec<(egui::Rect, bool)> {
    let ctx = &h.ctx;
    ctx.viewport(|viewport| {
        viewport
            .prev_pass
            .widgets
            .layers()
            .flat_map(|(_, rects)| rects.iter())
            .filter(|rect| rect.sense.senses_click() || rect.sense.is_focusable())
            .map(|rect| (rect.interact_rect, rect.enabled))
            .collect()
    })
}

fn configure(h: &mut Harness<'_, State>, theme: Theme, language: Language, size: (f32, f32)) {
    {
        let state = h.state_mut();
        state.theme = theme;
        state.language = language;
    }
    h.set_size(egui::vec2(size.0, size.1));
    h.run_steps(4);
}

/// Labels that are still Fluent ids.
fn raw_ids(h: &Harness<'_, State>) -> Vec<String> {
    h.root()
        .children_recursive()
        .filter_map(|node| node.accesskit_node().label())
        .filter(|label| label.starts_with("group-") || label.starts_with("error-"))
        .collect()
}

#[test]
fn every_state_fits_every_theme_size_and_language() {
    let output = std::env::var_os("FERROSKY_GROUP_SCREENSHOTS").map(std::path::PathBuf::from);
    if let Some(output) = &output {
        std::fs::create_dir_all(output).unwrap();
    }
    let mut problems = Vec::new();
    for case in cases() {
        let mut h = harness(&case, output.is_some());
        for mode in [Mode::Panel, Mode::Banner] {
            h.state_mut().mode = mode;
            let mode_name = if mode == Mode::Panel {
                "panel"
            } else {
                "banner"
            };
            for theme in THEMES {
                for size in SIZES {
                    for language in LANGUAGES {
                        configure(&mut h, theme, language, size);
                        let tag = format!(
                            "{}-{mode_name}-{theme:?}-{}x{}-{language:?}",
                            case.name, size.0, size.1
                        );
                        let screen = h.ctx.content_rect();
                        for (rect, _) in interactive(&h) {
                            if rect.left() < screen.left() - 0.5
                                || rect.right() > screen.right() + 0.5
                            {
                                problems.push(format!(
                                    "{tag}: a control spans x {:.0}..{:.0} of {:.0}",
                                    rect.left(),
                                    rect.right(),
                                    screen.right()
                                ));
                            }
                        }
                        for id in raw_ids(&h) {
                            problems.push(format!("{tag}: raw Fluent id {id:?}"));
                        }
                        if mode == Mode::Panel && (case.cancel || case.release) {
                            let name = if let Some(active) =
                                case.data.as_ref().and_then(|data| data.active.as_ref())
                            {
                                crate::i18n::tr!(
                                    language,
                                    "group-barrier-cancel-named",
                                    kind = kind_label(active.kind, language)
                                )
                            } else {
                                crate::i18n::tr!(language, "group-hold-release-named", reason = "")
                                    .trim_end()
                                    .to_owned()
                            };
                            let found = h.query_all_by_label_contains(&name).next();
                            match found {
                                Some(node) => {
                                    let rect = node.rect();
                                    if rect.bottom() > screen.bottom() || rect.top() < 0.0 {
                                        problems.push(format!(
                                            "{tag}: the action {name:?} is outside the window at y {:.0}..{:.0}",
                                            rect.top(),
                                            rect.bottom()
                                        ));
                                    }
                                }
                                None => problems.push(format!("{tag}: no action {name:?}")),
                            }
                        }
                        if let Some(output) = &output {
                            let image = h.render().expect("render");
                            if theme == Theme::Night
                                && image.pixels().any(|pixel| pixel[1] != 0 || pixel[2] != 0)
                            {
                                problems.push(format!("{tag}: Night paints light outside red"));
                            }
                            let language_code = if language == Language::English {
                                "en"
                            } else {
                                "de"
                            };
                            image
                                .save(output.join(format!(
                                    "{}-{mode_name}-{theme:?}-{}x{}-{language_code}.png",
                                    case.name, size.0, size.1
                                )))
                                .unwrap();
                        }
                    }
                }
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

fn case(name: &str) -> Case {
    cases()
        .into_iter()
        .find(|case| case.name == name)
        .expect("case")
}

#[test]
fn cancel_asks_first_and_the_keyboard_reaches_it() {
    let case = case("barrier-preparing");
    let mut h = harness(&case, false);
    h.run_steps(4);
    // Tab reaches the Cancel button first: the summary has no controls.
    // The scroll area takes the first stop (as everywhere in the app); the cancel button is
    // the first control after it, so the summary adds no stop.
    let mut stops = 0;
    while !h.get_by_label("Cancel group dither").is_focused() && stops < 3 {
        h.key_press(egui::Key::Tab);
        h.run_steps(4);
        stops += 1;
    }
    assert!(
        h.get_by_label("Cancel group dither").is_focused() && stops <= 2,
        "Tab reaches the cancel button within two stops, took {stops}"
    );
    h.key_press(egui::Key::Enter);
    h.run_steps(4);
    assert!(h.state().panel.confirming(), "Enter opens the question");
    assert!(
        h.state().out.is_empty(),
        "nothing is sent before the answer"
    );
    // The safe answer has the focus; Escape closes the question without a request.
    h.key_press(egui::Key::Escape);
    h.run_steps(4);
    assert!(!h.state().panel.confirming());
    assert_eq!(h.state().out.len(), 0);
    // Confirming sends the cancel for the active request.
    h.get_by_label("Cancel group dither").click();
    h.run_steps(4);
    assert!(h.state().panel.confirming());
    h.get_by_label("Cancel group action").click();
    h.run_steps(4);
    assert_eq!(
        h.state().out,
        [Request::Cancel(ferrosky_proto::Uuid::from_u128(100))]
    );
    assert!(!h.state().panel.confirming());
}

#[test]
fn keep_running_sends_nothing_and_a_finished_barrier_closes_the_question() {
    let case = case("barrier-preparing");
    let mut h = harness(&case, false);
    h.run_steps(4);
    h.get_by_label("Cancel group dither").click();
    h.run_steps(4);
    h.get_by_label("Keep it running").click();
    h.run_steps(4);
    assert!(!h.state().panel.confirming() && h.state().out.is_empty());
    h.get_by_label("Cancel group dither").click();
    h.run_steps(4);
    assert!(h.state().panel.confirming());
    h.state_mut().data.as_mut().expect("data").active = None;
    h.run_steps(4);
    assert!(!h.state().panel.confirming());
}

#[test]
fn only_own_holds_can_be_released() {
    let case = case("hold-active");
    let mut h = harness(&case, false);
    h.run_steps(4);
    assert_eq!(h.query_all_by_label_contains("Release the hold").count(), 1);
    h.get_by_label("Release the hold: plate solve").click();
    h.run_steps(2);
    assert_eq!(
        h.state().out,
        [Request::Release(ferrosky_proto::Uuid::from_u128(8))]
    );
}

#[test]
fn standalone_leads_to_the_setup() {
    let case = case("standalone");
    let mut h = harness(&case, false);
    h.run_steps(4);
    h.get_by_label("This instance is not part of a group");
    h.get_by_label("Set up group").click();
    h.run_steps(2);
    assert_eq!(h.state().out, [Request::Setup]);
}

#[test]
fn chip_and_banner_follow_the_state() {
    let language = Language::English;
    let view = |case: &Case| -> Option<String> {
        banner_text(
            &View {
                data: case.data.as_ref(),
                own: case.own,
                now_s: NOW_S,
                online: true,
            },
            language,
        )
    };
    let chip_of = |name: &str| chip(case(name).data.as_ref().expect("data"), language);
    assert_eq!(chip_of("standalone"), None);
    assert_eq!(
        chip_of("leader-alone"),
        Some((Status::Idle, "Leader, no followers".to_owned()))
    );
    assert_eq!(
        chip_of("leader-followers"),
        Some((Status::Done, "Leader: 2 of 2 linked".to_owned()))
    );
    assert_eq!(
        chip_of("leader-link-lost"),
        Some((Status::NeedsYou, "Leader: 0 of 1 linked".to_owned()))
    );
    assert_eq!(
        chip_of("follower-link-up"),
        Some((Status::Done, "Follower, leader linked".to_owned()))
    );
    assert_eq!(
        chip_of("follower-leader-lost-pause"),
        Some((Status::NeedsYou, "Follower, leader lost".to_owned()))
    );
    assert_eq!(
        chip_of("barrier-preparing"),
        Some((Status::Running, "Group dither: Preparing".to_owned()))
    );
    assert_eq!(view(&case("standalone")), None);
    assert_eq!(view(&case("leader-followers")), None);
    assert_eq!(
        view(&case("barrier-preparing")).as_deref(),
        Some("Group dither in progress (Preparing)")
    );
    assert_eq!(
        view(&case("follower-barrier-settling")).as_deref(),
        Some("Paused for group meridian flip (Settling)")
    );
    assert_eq!(
        view(&case("hold-active")).as_deref(),
        Some("Group on hold: plate solve")
    );
}
