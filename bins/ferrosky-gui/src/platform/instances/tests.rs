// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use super::*;
use crate::test_window::BuildCtx as _;
use crate::theme::Theme;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable as _;

fn rigs() -> serde_json::Value {
    let camera = "zwo:sn:0123456789";
    serde_json::json!([
        {"instance": "default", "known": true, "assignable": true, "profile": "Refraktor",
         "devices": [
            {"kind": "mount", "deviceId": "onstep:serial:COM4", "name": "Montierung im Garten",
             "connected": true, "sharedWith": []},
            {"kind": "camera", "deviceId": camera, "name": "ZWO ASI2600MM Pro", "connected": false,
             "sharedWith": ["kamera-2"]},
            {"kind": "guider", "deviceId": "guider:internal", "connected": false, "sharedWith": []}
         ]},
        {"instance": "kamera-2", "known": true, "assignable": true, "profile": "Weitfeld",
         "devices": [
            {"kind": "camera", "deviceId": camera, "name": "ZWO ASI2600MM Pro", "connected": false,
             "sharedWith": ["default"]}
         ]},
        {"instance": "kamera-mit-einem-sehr-langen-name", "known": true, "assignable": true,
         "profile": "Standard", "devices": []}
    ])
}

fn found() -> Vec<DeviceDescriptorDto> {
    serde_json::from_value(serde_json::json!([
        {"id": "zwo:sn:0123456789", "kind": "camera", "backend": "zwo", "name": "ZWO ASI2600MM Pro",
         "displayName": "ZWO ASI2600MM Pro", "hasSetupDialog": false, "supportedActions": []},
        {"id": "sim:camera", "kind": "camera", "backend": "sim", "name": "Simulator",
         "displayName": "Meine Testkamera", "renamed": true, "hasSetupDialog": false,
         "supportedActions": [], "claimedBy": {"instance": "kamera-2", "pid": 7}}
    ]))
    .unwrap()
}

fn reading(role: &str) -> Box<Reading> {
    let grouped = role != "standalone";
    let group = grouped.then_some("obs");
    let follower = if grouped { "follower" } else { "standalone" };
    let list = serde_json::json!([
        {"name": "default", "port": 7420, "state": "running", "main": true, "current": true,
         "managed": false, "busy": false, "role": role, "group": group},
        {"name": "kamera-2", "port": 7421, "state": "running", "main": false, "current": false,
         "managed": true, "busy": true, "role": follower, "group": group},
        {"name": "kamera-mit-einem-sehr-langen-name", "port": 7422, "state": "failed",
         "main": false, "current": false, "managed": true, "busy": false, "role": "standalone",
         "error": "der Port 7422 ist schon vergeben"}
    ]);
    let followers = if role == "leader" {
        serde_json::json!([
            {"name": "kamera-2", "remote": false}, {"name": "nuc-am-refraktor", "remote": true}
        ])
    } else {
        serde_json::json!([])
    };
    Box::new(Reading {
        list: serde_json::from_value(serde_json::json!({"supported": true, "instances": list}))
            .unwrap(),
        group: Some(
            serde_json::from_value(serde_json::json!({
                "source": if grouped { "api" } else { "none" }, "name": group, "role": role,
                "leaderUrl": (role == "follower").then_some("http://192.168.178.40:7420"),
                "followers": followers,
                "rules": {"maxWaitS": 300, "onLeaderLost": "pause", "followTarget": true,
                          "followGroupSequence": false}
            }))
            .unwrap(),
        ),
        live: None,
        rigs: serde_json::from_value(rigs()).unwrap(),
    })
}

fn loaded(role: &str) -> Panel {
    let mut panel = Panel::default();
    let read = reading(role);
    panel.apply(Update::Loaded(Ok(read)), Language::English);
    // No reading while the test looks.
    panel.next_load = Some(Instant::now() + Duration::from_secs(600));
    panel
}

pub(super) fn examples() -> Vec<(&'static str, Panel)> {
    let mut old = Panel::default();
    old.apply(Update::Loaded(Err(Failure::Unsupported)), Language::English);
    let mut leader = loaded("leader");
    leader.apply(
        Update::Invited(Ok(GroupInvitationDto {
            name: "nuc-am-refraktor".to_owned(),
            code: format!("fskgroup-{}", "eyJncm91cCI6Im9icyIs".repeat(9)),
        })),
        Language::English,
    );
    let mut busy = loaded("leader");
    busy.question = Some(Question::Busy(
        "kamera-2".to_owned(),
        Action::Dissolve { force: false },
    ));
    let mut remove = loaded("standalone");
    remove.question = Some(Question::Remove("kamera-2".to_owned()));
    let mut devices = loaded("standalone");
    devices.opened = Some("default".to_owned());
    let mut choosing = loaded("standalone");
    choosing.opened = Some("kamera-2".to_owned());
    choosing.choice = Some(devices::Choice {
        instance: "kamera-2".to_owned(),
        kind: DeviceKindDto::Camera,
        current: Some("zwo:sn:0123456789".to_owned()),
        found: Some(found()),
    });
    vec![
        ("instances-devices", devices),
        ("instances-choose-device", choosing),
        ("instances-loading", Panel::default()),
        ("instances-too-old", old),
        ("instances-alone", loaded("standalone")),
        ("instances-leader", leader),
        ("instances-follower", loaded("follower")),
        ("instances-busy", busy),
        ("instances-remove", remove),
    ]
}

type State = (Panel, Vec<Action>);

fn harness(panel: Panel, language: Language) -> Harness<'static, State> {
    let mut first = true;
    let mut h = Harness::builder()
        .with_size(egui::vec2(900.0, 2400.0))
        .build_ctx_state(
            move |ctx, (panel, actions): &mut State| {
                if std::mem::take(&mut first) {
                    Theme::Dark.apply(ctx);
                    ctx.request_repaint();
                } else {
                    egui::CentralPanel::default().show(&mut crate::test_window::root(ctx), |ui| {
                        actions.extend(panel.show(ui, language, true));
                    });
                }
            },
            (panel, Vec::new()),
        );
    h.run_steps(3);
    h
}

fn click(h: &mut Harness<'static, State>, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(3);
}

#[test]
fn the_open_page_asks_for_the_list() {
    let h = harness(Panel::default(), Language::English);
    assert_eq!(h.state().1, [Action::Load]);
}

#[test]
fn an_instance_is_created_under_a_tidy_name() {
    let mut panel = loaded("standalone");
    panel.name = " Kamera-3 ".to_owned();
    let mut h = harness(panel, Language::German);
    click(&mut h, "Anlegen und starten");
    let create = Action::Create("kamera-3".to_owned());
    assert_eq!(h.state().1, std::slice::from_ref(&create));
    h.state_mut()
        .0
        .apply(Update::Done(create, Ok(())), Language::German);
    h.run_steps(3);
    assert!(
        h.query_by_label_contains("kamera-3 wird gestartet")
            .is_some()
    );
    assert_eq!(h.state().0.name, "");
}

#[test]
fn a_group_is_set_up_and_a_working_instance_is_asked_about() {
    let mut h = harness(loaded("standalone"), Language::German);
    // The third instance stays out.
    h.get_by_role_and_label(
        egui::accesskit::Role::CheckBox,
        "kamera-mit-einem-sehr-langen-name",
    )
    .click();
    h.run_steps(3);
    click(&mut h, "Gruppe einrichten");
    let form = |force| Action::Form {
        request: GroupRequest {
            name: "obs".to_owned(),
            leader: "default".to_owned(),
            followers: vec!["kamera-2".to_owned()],
            remote: Vec::new(),
            rules: GroupRulesDto {
                max_wait_s: 300,
                on_leader_lost: OnLeaderLostDto::Pause,
                follow_target: true,
                follow_group_sequence: false,
            },
        },
        force,
    };
    assert_eq!(h.state().1, [form(false)]);
    let refused = Err(Refusal::Busy("kamera-2".to_owned()));
    h.state_mut()
        .0
        .apply(Update::Done(form(false), refused), Language::German);
    h.run_steps(3);
    assert!(h.query_by_label("kamera-2 arbeitet gerade").is_some());
    click(&mut h, "Trotzdem fortfahren");
    assert_eq!(h.state().1.last(), Some(&form(true)));
    assert!(h.state().0.question.is_none());
}

#[test]
fn a_member_on_another_computer_can_be_dropped() {
    let mut h = harness(loaded("leader"), Language::English);
    click(&mut h, "Take nuc-am-refraktor out of the group");
    click(&mut h, "Apply changes");
    let Some(Action::Form { request, .. }) = h.state().1.last() else {
        panic!("{:?}", h.state().1);
    };
    assert_eq!(request.remote, Vec::<String>::new());
    assert_eq!(request.followers, ["kamera-2"]);
}

#[test]
fn a_follower_of_another_computer_can_only_leave() {
    let mut h = harness(loaded("follower"), Language::English);
    assert!(h.query_by_label("Apply changes").is_none());
    click(&mut h, "Leave group");
    assert_eq!(h.state().1, [], "asks first");
    let leave: Vec<_> = h.query_all_by_label("Leave group").collect();
    leave.last().unwrap().click();
    h.run_steps(3);
    assert_eq!(h.state().1, [Action::Dissolve { force: false }]);
}

#[test]
fn opening_an_instance_leads_there() {
    let mut h = harness(loaded("standalone"), Language::English);
    click(&mut h, "Open kamera-2");
    let open = Action::Open {
        name: "kamera-2".to_owned(),
        main: false,
        devices: false,
    };
    assert_eq!(h.state().1, [open]);
    let door = Door {
        access: InstanceAccessDto {
            port: 7421,
            client: None,
        },
        main: false,
        devices: false,
    };
    let door = h
        .state_mut()
        .0
        .apply(Update::Opened(Ok(door)), Language::English);
    assert_eq!(door.unwrap().access.port, 7421);
}

#[test]
fn the_top_bar_offers_the_running_instances() {
    let mut panel = loaded("standalone");
    let running: Vec<_> = panel.running().iter().map(|one| one.port).collect();
    assert!(running.len() > 1);
    let other = panel
        .running()
        .iter()
        .find(|one| !one.current)
        .map(|one| (one.port, one.name.clone(), one.main))
        .unwrap();
    assert_eq!(panel.open(1), None, "no such instance");
    let (port, name, main) = other;
    let open = Action::Open {
        name,
        main,
        devices: false,
    };
    assert_eq!(panel.open(port), Some(open));
    assert_eq!(panel.open(port), None, "one at a time");
    assert_eq!(Panel::default().running().len(), 0);
}

#[test]
fn a_blocked_button_says_why() {
    let mut panel = loaded("standalone");
    panel.name = "Kamera_3".to_owned();
    let mut h = harness(panel, Language::English);
    let rule = Language::English.t("instances-name-rule");
    assert!(h.query_by_label(rule).is_some());
    click(&mut h, "Create and start");
    assert!(h.state().1.is_empty(), "nothing is sent");
    let code = Language::English.t("instances-group-code-missing");
    assert!(h.query_by_label(code).is_some());
    h.state_mut().0.name.clear();
    h.run_steps(3);
    assert!(h.query_by_label(rule).is_none());
    let missing = Language::English.t("instances-name-missing");
    assert!(h.query_by_label(missing).is_some());
    // Nobody is ticked: the group would have only its leader.
    for name in ["kamera-2", "kamera-mit-einem-sehr-langen-name"] {
        h.get_by_role_and_label(egui::accesskit::Role::CheckBox, name)
            .click();
        h.run_steps(3);
    }
    let alone = Language::English.t("instances-group-alone");
    assert!(h.query_by_label(alone).is_some());
}

#[test]
fn the_devices_of_another_instance_are_changed_from_here() {
    let mut h = harness(loaded("standalone"), Language::German);
    assert!(
        h.query_all_by_label_contains("ist auch in kamera-2 gewählt")
            .next()
            .is_some(),
        "the conflict is visible without a click"
    );
    click(&mut h, "Geräte von kamera-2");
    click(&mut h, "Kamera von kamera-2 ändern");
    assert_eq!(h.state().1, [Action::Search(DeviceKindDto::Camera)]);
    h.state_mut().0.apply(
        Update::Found(DeviceKindDto::Camera, Ok(found())),
        Language::German,
    );
    h.run_steps(3);
    // Another instance has it connected.
    click(&mut h, "Meine Testkamera");
    assert_eq!(h.state().1.len(), 1);
    click(&mut h, "Kein Gerät");
    assert_eq!(
        h.state().1[1],
        Action::Assign {
            name: "kamera-2".to_owned(),
            kind: DeviceKindDto::Camera,
            device: None,
        }
    );
    assert!(h.state().0.choice.is_none());
}

#[test]
fn a_connected_device_has_no_change_button() {
    let mut h = harness(loaded("standalone"), Language::German);
    click(&mut h, "Geräte von default");
    assert!(h.query_by_label("Montierung von default ändern").is_none());
    let why = Language::German.t("instances-disconnect-first");
    assert!(h.query_by_label(why).is_some());
    click(&mut h, "Geräteseite von default öffnen");
    assert_eq!(h.state().1, [Action::ShowDevices]);
}
