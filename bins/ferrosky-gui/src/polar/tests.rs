// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use super::{preview::FrameMapping, *};
use crate::test_window::BuildCtx;
use crate::theme::Theme;
use eframe::egui::accesskit::Role;
use egui_kittest::{Harness, kittest::Queryable};
use ferrosky_proto::polar::{
    PolarCorrectionDto, PolarEndReason, PolarEndedEvent, PolarEstimation, PolarMeasurementEvent,
    PolarMeasurementStatus, PolarMethod, PolarOverlayDto, PolarProgressEvent,
};

impl Panel {
    /// Seed a session in the live adjustment step, with the same frame and measurement.
    pub(crate) fn set_test_adjusting(&mut self, ctx: &egui::Context) {
        self.set_test_result(ctx);
        // The seeded session is unknown to any daemon: never poll it.
        self.next_refresh = Some(Instant::now() + Duration::from_secs(3600));
        if let Some(session) = self.session.as_mut() {
            session.status = PolarSessionStatus::Running;
            session.step = PolarStep::Adjusting;
            session.ended = None;
            session.progress = Some(PolarProgressEvent {
                session_id: session.id,
                status: "adjusting".into(),
                fraction: None,
            });
        }
    }

    /// Seed a completed alignment and a frame with known correction geometry for rendering.
    pub(crate) fn set_test_result(&mut self, ctx: &egui::Context) {
        let session_id = Uuid::new_v4();
        let image_id = Uuid::new_v4();
        let frame = PolarFrameEvent {
            session_id,
            image_id,
            overlay: Some(PolarOverlayDto {
                reference_star_px: [138.0, 76.0],
                arcsec_per_px: Some(4.0),
                correction: Some(PolarCorrectionDto {
                    origin: [138.0, 76.0],
                    altitude: [166.0, 66.0],
                    azimuth: [145.0, 106.0],
                    total: [173.0, 96.0],
                }),
            }),
        };
        let measurement = PolarMeasurementEvent {
            session_id,
            at: None,
            sample_index: 12,
            initial_azimuth_error_arcmin: Some(-6.8),
            initial_altitude_error_arcmin: Some(4.1),
            initial_total_error_arcmin: Some(7.94),
            azimuth_error_arcmin: Some(0.35),
            altitude_error_arcmin: Some(-0.22),
            total_error_arcmin: Some(0.41),
            azimuth_turns: Some(0.25),
            altitude_turns: Some(-1.5),
            initial_error_large: false,
            initial_error_huge: false,
            declination_spread_large: false,
            declination_spread_arcsec: 14.0,
            near_east_west: false,
            turn_mismatch_deg: None,
            distance_to_east_west_deg: Some(35.0),
            tolerance_arcmin: 1.0,
            consecutive_below_tolerance: 3,
            auto_finish_met: true,
            northern: true,
            estimation: PolarEstimation::Continuous,
            status: PolarMeasurementStatus::Valid,
        };
        let mut image = egui::ColorImage::filled([320, 192], egui::Color32::from_gray(13));
        for i in 0..96 {
            let x = (19 * i + 37 * i * i) % 316 + 2;
            let y = (73 * i + 3 * i * i) % 188 + 2;
            let brightness = u8::try_from((i * 17) % 192 + 48).unwrap();
            image[(x, y)] = egui::Color32::from_gray(brightness);
            image[(x + 1, y)] = egui::Color32::from_gray(brightness / 3);
        }
        image[(138, 76)] = egui::Color32::WHITE;
        self.apply(
            ctx,
            Update::Started(Ok(PolarSessionDto {
                id: session_id,
                job_id: Uuid::new_v4(),
                method: PolarMethod::ThreePoint,
                status: PolarSessionStatus::Ended,
                step: PolarStep::Finished,
                index: 5,
                progress: None,
                measurement: Some(measurement.clone()),
                frame: Some(frame.clone()),
                adjuster: None,
                ended: Some(PolarEndedEvent {
                    session_id,
                    reason: PolarEndReason::Completed,
                    achieved: true,
                    final_measurement: Some(measurement),
                    error: None,
                    error_reason: None,
                    error_reason_args: std::collections::BTreeMap::default(),
                }),
            })),
        );
        self.preview_pending = Some(image_id);
        self.preview_requested = Some(image_id);
        self.apply(
            ctx,
            Update::Preview(
                image_id,
                Ok(Preview {
                    frame,
                    sensor: [320, 192],
                    image,
                }),
            ),
        );
    }
}

#[test]
fn result_actions_and_overlay_are_accessible_in_night_mode() {
    let mut harness = polar_harness(false);
    let overlay = harness.get_by_role_and_label(Role::Image, "Polar alignment frame");
    let legend = overlay.value().unwrap();
    assert!(legend.contains("Altitude solid") && legend.contains("Azimuth dashed"));
    harness
        .get_by_role_and_label(Role::Button, "Next: focus")
        .click();
    harness.run_steps(1);
    assert!(matches!(harness.state_mut().1.take(), Some(Action::Focus)));
    harness
        .get_by_role_and_label(Role::Button, "Next: choose a target")
        .click();
    harness.run_steps(1);
    assert!(matches!(
        harness.state_mut().1.take(),
        Some(Action::Targets)
    ));
}

#[test]
fn adjusting_overlay_can_select_the_reference_from_the_keyboard() {
    let mut harness = polar_harness(true);
    harness
        .get_by_role_and_label(Role::Image, "Polar alignment frame")
        .focus();
    harness.run_steps(1);
    harness.key_press(egui::Key::ArrowRight);
    harness.run_steps(1);
    harness.key_press(egui::Key::ArrowUp);
    harness.run_steps(1);
    harness.key_press(egui::Key::Enter);
    harness.run_steps(1);
    assert!(matches!(
        harness.state_mut().1.take(),
        Some(Action::Request(Request::Command(_, Command::Reference(point))))
            if (point.x - 140.0).abs() < f64::EPSILON && (point.y - 74.0).abs() < f64::EPSILON
    ));
}

fn polar_harness(active: bool) -> Harness<'static, (Panel, Option<Action>)> {
    let mut initialize = true;
    let mut harness = Harness::builder()
        .with_size(egui::vec2(810.0, 550.0))
        .build_ctx_state(
            move |ctx, (panel, result)| {
                if std::mem::take(&mut initialize) {
                    Theme::Night.apply(ctx);
                    if active {
                        panel.set_test_adjusting(ctx);
                    } else {
                        panel.set_test_result(ctx);
                    }
                    ctx.request_repaint();
                    return;
                }
                egui::CentralPanel::default().show(&mut crate::test_window::root(ctx), |ui| {
                    if let Some(action) = panel.show(ui, true, None, Language::English) {
                        *result = Some(action);
                    }
                });
            },
            (Panel::default(), None),
        );
    harness.run_steps(1);
    harness
}

#[test]
fn overlay_and_click_share_original_frame_coordinates() {
    let mapping = FrameMapping {
        rect: egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(800.0, 500.0)),
        sensor: [1600, 1000],
    };
    let point = egui::pos2(210.0, 395.0);
    assert_eq!(mapping.on_screen([400.0, 750.0]), point);
    assert_eq!(
        mapping.on_sensor(point),
        Some(PolarReferenceStarRequest { x: 400.0, y: 750.0 })
    );
    assert_eq!(mapping.on_sensor(egui::pos2(810.0, 520.0)), None);
}

#[test]
fn session_refresh_and_preview_requests_do_not_overlap_themselves() {
    let id = Uuid::new_v4();
    let image_id = Uuid::new_v4();
    let session = PolarSessionDto {
        id,
        job_id: Uuid::new_v4(),
        method: PolarMethod::ThreePoint,
        status: PolarSessionStatus::Running,
        step: PolarStep::Adjusting,
        index: 4,
        progress: None,
        measurement: None,
        frame: Some(PolarFrameEvent {
            session_id: id,
            image_id,
            overlay: None,
        }),
        adjuster: None,
        ended: None,
    };
    let found = session.clone();
    let ctx = egui::Context::default();
    let mut panel = Panel::default();
    panel.apply(&ctx, Update::Started(Ok(session.clone())));
    let mut requests = panel.pending_requests(false);
    assert!(matches!(requests.next(), Some(Request::Refresh(id_requested)) if id_requested == id));
    assert!(matches!(requests.next(), Some(Request::Preview(frame)) if frame.image_id == image_id));
    assert!(requests.next().is_none());
    assert_eq!(panel.pending_requests(false).count(), 0);

    panel.apply(
        &ctx,
        Update::Refreshed(Ok(PolarSessionDto {
            status: PolarSessionStatus::Ended,
            ..session
        })),
    );
    assert_eq!(panel.pending_requests(false).count(), 0);
    panel.apply(
        &ctx,
        Update::Preview(Uuid::new_v4(), Err("late response".into())),
    );
    assert_eq!(panel.preview_pending, Some(image_id));
    assert!(panel.preview_error.is_none());

    // The page looks for a session of another client only while it is open, and takes it over.
    assert_eq!(panel.pending_requests(false).count(), 0);
    assert!(matches!(
        panel.pending_requests(true).next(),
        Some(Request::Seek)
    ));
    assert_eq!(panel.pending_requests(true).count(), 0);
    let other = Uuid::new_v4();
    panel.apply(
        &ctx,
        Update::Found(Some(Box::new(PolarSessionDto { id: other, ..found }))),
    );
    assert_eq!(panel.active().map(|session| session.id), Some(other));
}

#[test]
fn table_names_the_direction_and_both_error_sets() {
    let harness = polar_harness(true);
    // Azimuth +0.35 and altitude -0.22 in the northern hemisphere.
    harness.get_by_label("Move left (west)");
    harness.get_by_label("Move up");
    harness.get_by_label("3 samples within tolerance");
    harness.get_by_label("21\u{2033}");
    harness.get_by_label("13\u{2033}");
    harness.get_by_label("25\u{2033}");
    harness.get_by_label("at the start 6\u{2032} 48\u{2033}");
    harness.get_by_label("at the start 4\u{2032} 6\u{2033}");
    harness.get_by_label("at the start 7\u{2032} 56\u{2033}");
    let gauge =
        harness.get_by_role_and_label(Role::ProgressIndicator, "Total error against tolerance");
    let value = gauge.value().unwrap();
    assert!(value.contains("25\u{2033}") && value.contains("within tolerance"));
}

/// Every colour a shape paints, to prove the Night view stays red.
fn shape_colors(shape: &egui::Shape, out: &mut Vec<egui::Color32>) {
    use egui::{Shape, epaint::ColorMode};
    let stroke = |stroke: &egui::Stroke, out: &mut Vec<egui::Color32>| {
        if stroke.width > 0.0 {
            out.push(stroke.color);
        }
    };
    match shape {
        Shape::Vec(shapes) => shapes.iter().for_each(|shape| shape_colors(shape, out)),
        Shape::Circle(circle) => {
            out.push(circle.fill);
            stroke(&circle.stroke, out);
        }
        Shape::LineSegment { stroke: line, .. } => stroke(line, out),
        Shape::Path(path) => {
            out.push(path.fill);
            if path.stroke.width > 0.0
                && let ColorMode::Solid(color) = path.stroke.color
            {
                out.push(color);
            }
        }
        Shape::Rect(rect) => {
            out.push(rect.fill);
            stroke(&rect.stroke, out);
        }
        Shape::Text(text) => {
            let mut colors = text.galley.job.sections.iter().map(|s| s.format.color);
            out.extend(colors.by_ref().filter(|c| *c != egui::Color32::PLACEHOLDER));
            out.extend(text.override_text_color);
            out.push(text.fallback_color);
        }
        Shape::Mesh(mesh) => out.extend(mesh.vertices.iter().map(|vertex| vertex.color)),
        _ => {}
    }
}

#[test]
fn night_view_paints_red_only_and_keeps_the_series_apart_by_stroke() {
    let mut harness = polar_harness(true);
    harness.run_steps(2);
    let mut colors = Vec::new();
    for clipped in &harness.output().shapes {
        shape_colors(&clipped.shape, &mut colors);
    }
    assert!(
        colors.len() > 100,
        "only {} colours were painted",
        colors.len()
    );
    // Fully transparent fills carry no light.
    let stray: Vec<_> = colors
        .iter()
        .filter(|color| color.a() > 0 && (color.g() != 0 || color.b() != 0))
        .collect();
    assert!(stray.is_empty(), "non-red colours in Night: {stray:?}");
    // Altitude is solid, azimuth dashed and total thick, whatever the hue.
    let night = Theme::Night.tokens();
    assert!(night.color.chart.iter().all(|color| color.g() == 0));
    assert!(night.shape.focus > night.shape.emphasis);
}

#[test]
fn zoomed_region_and_frame_are_both_labelled_images() {
    let harness = polar_harness(true);
    harness.get_by_role_and_label(Role::Image, "Zoomed correction region");
    harness.get_by_role_and_label(Role::Image, "Polar alignment frame");
}

/// An AAPA with one gear ratio still missing, as the daemon reports it.
pub(crate) fn adjuster_dto(connected: bool) -> ferrosky_proto::polar_adjuster::PolarAdjusterDto {
    let axis = serde_json::json!({"stepsPerUnit": 100.0, "speed": 20});
    let mut dto = serde_json::json!({
        "kind": "aapa", "address": "COM5", "automatic": true, "connected": connected,
        "capabilities": {"home": true, "altitudeBacklash": true, "selfAligning": false,
            "calibration": "gearRatio", "speedMin": 1, "speedMax": 100, "maxMoveArcmin": 60.0},
        "settings": {"azimuth": axis, "altitude": axis, "settleS": 2.0},
        "gearRatioMissing": ["altitude"], "moveCapConfirmAboveArcmin": 60.0,
        "available": [
            {"kind": "oapa", "name": "OAPA", "serial": true, "network": true},
            {"kind": "aapa", "name": "AAPA", "serial": true, "network": true},
        ],
    });
    if connected {
        dto["status"] = serde_json::json!({"state": "Idle", "moving": false,
            "position": {"azimuthArcmin": 3.5, "altitudeArcmin": -1.25}});
    }
    serde_json::from_value(dto).unwrap()
}

impl Panel {
    pub(crate) fn set_test_adjuster(
        &mut self,
        dto: ferrosky_proto::polar_adjuster::PolarAdjusterDto,
    ) {
        self.adjuster.set_test(dto);
    }

    /// `kind` none, a connected AAPA and its open settings.
    pub(crate) fn set_test_adjuster_stage(&mut self, configured: bool) {
        let mut dto = adjuster_dto(configured);
        if !configured {
            dto.kind = ferrosky_proto::polar_adjuster::PolarAdjusterKind::None;
            dto.capabilities = None;
            dto.settings = None;
        }
        self.set_test_adjuster(dto);
    }
}

fn setup_harness(
    dto: ferrosky_proto::polar_adjuster::PolarAdjusterDto,
) -> Harness<'static, (Panel, Option<Action>)> {
    let mut panel = Panel::default();
    panel.set_test_adjuster(dto);
    let mut initialize = true;
    let mut harness = Harness::builder()
        .with_size(egui::vec2(810.0, 1600.0))
        .build_ctx_state(
            move |ctx, (panel, result): &mut (Panel, Option<Action>)| {
                if std::mem::take(&mut initialize) {
                    Theme::Night.apply(ctx);
                    ctx.request_repaint();
                    return;
                }
                egui::CentralPanel::default().show(&mut crate::test_window::root(ctx), |ui| {
                    if let Some(action) = panel.show(ui, true, None, Language::English) {
                        *result = Some(action);
                    }
                });
            },
            (panel, None),
        );
    harness.run_steps(2);
    harness
}

fn sent(harness: &mut Harness<'static, (Panel, Option<Action>)>) -> Option<adjuster::Request> {
    match harness.state_mut().1.take() {
        Some(Action::Request(Request::Adjuster(request))) => Some(request),
        _ => None,
    }
}

#[test]
fn a_connected_adjuster_moves_by_hand_and_asks_for_its_gear_ratio() {
    use ferrosky_proto::polar_adjuster::PolarAdjusterAxis;
    let mut harness = setup_harness(adjuster_dto(true));
    harness.get_by_label("AAPA: connected, at rest");
    harness.get_by_label_contains("Altitude: The gear ratio is missing");
    harness
        .get_by_role_and_label(Role::Button, "Azimuth +5′")
        .click();
    harness.run_steps(1);
    let Some(adjuster::Request::Move(request)) = sent(&mut harness) else {
        panic!("no move was requested");
    };
    assert_eq!(request.axis, PolarAdjusterAxis::Azimuth);
    assert!((request.arcmin - 5.0).abs() < f64::EPSILON);
    // Nothing else is sent until the daemon answered.
    harness.run_steps(1);
    harness
        .get_by_role_and_label(Role::Button, "Altitude +5′")
        .click();
    harness.run_steps(1);
    assert!(sent(&mut harness).is_none());
}

#[test]
fn the_motors_can_be_stopped_while_they_move() {
    let mut dto = adjuster_dto(true);
    dto.operation = Some(ferrosky_proto::polar_adjuster::PolarAdjusterOperation::Move);
    let mut harness = setup_harness(dto);
    harness.get_by_label_contains("Wait until the polar adjuster has finished");
    harness
        .get_by_role_and_label(Role::Button, "Stop the motors")
        .click();
    harness.run_steps(1);
    assert!(matches!(sent(&mut harness), Some(adjuster::Request::Stop)));
}

#[test]
fn without_an_adjuster_only_the_way_to_set_one_up_shows() {
    let mut dto = adjuster_dto(false);
    dto.kind = ferrosky_proto::polar_adjuster::PolarAdjusterKind::None;
    dto.address.clear();
    let mut harness = setup_harness(dto);
    assert!(harness.query_by_label("Stop the motors").is_none());
    harness
        .get_by_role_and_label(Role::Button, "Set up a polar adjuster")
        .click();
    harness.run_steps(2);
    // The ports are asked for once the form is open.
    assert!(
        harness
            .state_mut()
            .0
            .pending_requests(false)
            .any(|request| { matches!(request, Request::Adjuster(adjuster::Request::Ports)) })
    );
    harness.get_by_label("Choose the port or enter the address first.");
}

#[test]
fn an_alignment_says_what_the_motors_did() {
    let mut harness = polar_harness(true);
    let step = |value: serde_json::Value| serde_json::from_value(value).unwrap();
    let show = |harness: &mut Harness<'static, (Panel, Option<Action>)>, event| {
        let panel = &mut harness.state_mut().0;
        panel.adjuster.set_test(adjuster_dto(true));
        panel.session.as_mut().unwrap().adjuster = Some(event);
        harness.run_steps(2);
    };
    let base = serde_json::json!({"sessionId": Uuid::new_v4(), "at": "2026-12-24T20:00:00Z",
        "sampleIndex": 3, "outcome": "moved", "azimuthArcmin": 2.1, "altitudeArcmin": -0.8,
        "probe": false, "automatic": true});
    show(&mut harness, step(base.clone()));
    harness.get_by_label_contains("moved azimuth +2.1′, altitude");
    harness.get_by_label("Hands off: the motors are aligning the mount.");
    assert!(
        harness
            .query_by_label("Show the turns of the knobs")
            .is_none()
    );

    let mut probe = base.clone();
    probe["probe"] = true.into();
    show(&mut harness, step(probe));
    harness.get_by_label_contains("test move, azimuth +2.1′");

    let mut failed = base;
    failed["outcome"] = "failed".into();
    failed["automatic"] = false.into();
    failed["reason"] = "polar-adjuster-limit".into();
    show(&mut harness, step(failed));
    harness.get_by_label_contains("Motors stopped: ");
    harness.get_by_label_contains("Pause and resume");
    assert!(harness.query_by_label("Stop the motors").is_none());
}

#[test]
fn the_pole_method_shows_its_own_steps_warning_and_refusal() {
    let mut harness = polar_harness(true);
    let session = harness.state_mut().0.session.as_mut().unwrap();
    session.method = PolarMethod::Pole;
    session.step = PolarStep::Measuring2;
    session.progress.as_mut().unwrap().status = "waitingForManualRotation".into();
    session.measurement.as_mut().unwrap().turn_mismatch_deg = Some(-20.0);
    harness.run_steps(2);
    harness.get_by_label_contains("until the bar is full, then let it rest");
    harness.get_by_label_contains("The camera turned differently from the mount");
    let session = harness.state_mut().0.session.as_mut().unwrap();
    session.progress = None;
    harness.run_steps(2);
    harness.get_by_label("Reference 2 of 2");

    let session = harness.state_mut().0.session.as_mut().unwrap();
    session.status = PolarSessionStatus::Ended;
    session.ended = Some(PolarEndedEvent {
        session_id: session.id,
        reason: PolarEndReason::Failed,
        achieved: false,
        final_measurement: None,
        error: Some("raw".into()),
        error_reason: Some("polar-field-far-from-pole".into()),
        error_reason_args: [("degrees", "14"), ("limit", "10")]
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .into(),
    });
    harness.run_steps(2);
    harness.get_by_label_contains("14 degrees from the celestial pole");
}

#[test]
fn choosing_the_pole_method_drops_the_start_position() {
    let mut harness = setup_harness(adjuster_dto(false));
    harness.get_by_label("Any clear part of the sky.");
    harness.get_by_label("Slew to a starting position");
    harness.get_by_label("At the pole").click();
    harness.run_steps(2);
    harness.get_by_label("The camera looks at the pole, turn once, faster.");
    assert!(
        harness
            .query_by_label("Slew to a starting position")
            .is_none()
    );
}

#[test]
fn another_program_shows_its_state_and_no_controls_of_a_device() {
    use ferrosky_proto::polar_adjuster::{
        PolarAdjusterKind, PolarAdjusterOption, PolarControllerDto,
    };
    let mut dto = adjuster_dto(false);
    dto.kind = PolarAdjusterKind::External;
    dto.address.clear();
    dto.settings = None;
    dto.capabilities = None;
    dto.gear_ratio_missing.clear();
    dto.available = vec![PolarAdjusterOption {
        kind: PolarAdjusterKind::External,
        name: "raw".into(),
        serial: false,
        network: false,
        default_address: None,
    }];
    let show = |dto| setup_harness(dto);
    let harness = show(dto.clone());
    harness.get_by_label("Other program: waiting for the program");
    harness.get_by_label_contains("moves the axes with its own motors");
    for absent in ["Connect", "Disconnect", "Move from here"] {
        assert!(harness.query_by_label(absent).is_none(), "{absent}");
    }

    dto.controller = Some(PolarControllerDto {
        name: "My rig".into(),
        ready: false,
        detail: Some("no power".into()),
    });
    let harness = show(dto.clone());
    harness.get_by_label("Other program: My rig is connected, its motors are not ready (no power)");

    dto.connected = true;
    dto.controller = Some(PolarControllerDto {
        name: "My rig".into(),
        ready: true,
        detail: None,
    });
    let mut harness = show(dto);
    harness.get_by_label("Other program: My rig is ready");
    harness
        .get_by_role_and_label(Role::Button, "Other device")
        .click();
    harness.run_steps(2);
    harness.get_by_role_and_label(Role::Button, "Save").click();
    harness.run_steps(1);
    let Some(adjuster::Request::Configure(request, connect)) = sent(&mut harness) else {
        panic!("nothing was saved");
    };
    assert_eq!(
        (request.kind, connect),
        (PolarAdjusterKind::External, false)
    );
}

#[test]
fn a_running_sequence_blocks_the_start_and_the_motors_and_says_why() {
    let mut harness = setup_harness(adjuster_dto(true));
    harness.state_mut().0.occupied = Some("shell-why-sequence");
    harness.run_steps(2);
    // Once for the alignment, once for the motors.
    assert_eq!(
        harness
            .query_all_by_label_contains("A sequence is running")
            .count(),
        2
    );
    harness
        .get_by_role_and_label(Role::Button, "Azimuth +5′")
        .click();
    harness.run_steps(1);
    assert!(sent(&mut harness).is_none());
    harness.state_mut().0.occupied = None;
    harness.run_steps(2);
    assert!(
        harness
            .query_by_label_contains("A sequence is running")
            .is_none()
    );
}
