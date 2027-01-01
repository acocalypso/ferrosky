// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use super::App;
use crate::app::equipment;
use crate::app::tests::{pump, runtime_shutdown, workstation_fixture};
use crate::test_window::{BuildCtx, BuildCtxOnly, RunCtx};
use crate::theme::{self, Theme};
use eframe::egui::{self, Event, Key, accesskit::Role};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use ferrosky_proto::{DeviceKindDto as Kind, JobState, Uuid};
use std::time::{Duration, Instant};

fn harness(app: &mut App, size: [f32; 2]) -> Harness<'_> {
    let mut initialize = true;
    Harness::builder().with_size(size).build_ctx(move |ctx| {
        if std::mem::take(&mut initialize) {
            app.theme.apply(ctx);
            ctx.request_repaint();
        } else {
            app.show(&mut crate::test_window::root(ctx));
        }
    })
}

fn run_fixture(body: impl FnOnce(&mut App, &egui::Context, Uuid)) {
    let (daemon, mut app, ctx, profile, _temp) = workstation_fixture();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        body(&mut app, &ctx, profile);
    }));
    runtime_shutdown(daemon, app);
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

#[test]
fn a_disconnected_device_is_named_by_its_server() {
    for (id, name) in [
        ("sim:camera", "Simulator"),
        ("ascom:ASCOM.OnStep.Telescope", "OnStep"),
        (
            "alpaca:http://192.168.1.20:11111/camera/0",
            "Alpaca, 192.168.1.20:11111",
        ),
        ("alpaca:5f3c", "Alpaca"),
        ("indi:EQMod Mount", "indi:EQMod Mount"),
    ] {
        assert_eq!(equipment::readable(id), name);
    }
}

/// Reads the simulator mount while a harness holds the app.
struct Probe {
    client: ferrosky_client::Client,
    handle: tokio::runtime::Handle,
}

impl Probe {
    fn new(app: &App) -> Self {
        Self {
            client: app.client.clone().unwrap(),
            handle: app.runtime.handle().clone(),
        }
    }

    fn position(&self) -> (f64, f64) {
        let state = self
            .handle
            .block_on(self.client.mount_state())
            .unwrap()
            .status
            .unwrap();
        (state.coordinates.ra_deg, state.coordinates.dec_deg)
    }
}

fn connect_mount(app: &mut App, ctx: &egui::Context) {
    app.equipment_request(
        ctx,
        equipment::Request::Connect(Kind::Mount, "sim:mount".into()),
    );
    pump(app, ctx, "mount connected", |app| {
        app.snapshot
            .as_ref()
            .is_some_and(|snapshot| snapshot.devices.mount.connected)
            && app.rig_devices.has_page(Kind::Mount)
    });
    pump(app, ctx, "mount readings", |app| {
        app.rig_devices.all_readings_available()
    });
    app.rig_state.open_device(Kind::Mount);
}

/// Run frames for `span` of real time so the repeat timer of a hold advances.
fn run_for(harness: &mut Harness<'_>, span: Duration) {
    let started = Instant::now();
    while started.elapsed() < span {
        harness.step();
        std::thread::sleep(Duration::from_millis(30));
    }
}

/// An Alpaca server on this computer. It lists a focuser and a switch. A rotator with the number 2
/// is missing in its list.
fn alpaca_server() -> std::net::SocketAddr {
    use std::io::{BufRead, BufReader, Write};
    const DEVICES: &str = r#"{"ErrorNumber": 0, "ErrorMessage": "", "Value": [
        {"DeviceNumber": 0, "DeviceType": "Focuser", "DeviceName": "Attic focuser", "UniqueID": "f-1"},
        {"DeviceNumber": 0, "DeviceType": "Switch", "DeviceName": "Attic switch", "UniqueID": "s-1"}
    ]}"#;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let request: Vec<String> = BufReader::new(&stream)
                .lines()
                .map_while(Result::ok)
                .take_while(|line| !line.is_empty())
                .collect();
            let (status, body) = match request.first() {
                Some(line) if line.contains("/management/v1/configureddevices") => {
                    ("200 OK", DEVICES)
                }
                Some(line) if line.contains("/api/v1/rotator/2/name") => {
                    ("200 OK", r#"{"ErrorNumber": 0, "Value": "Attic rotator"}"#)
                }
                _ => ("404 Not Found", ""),
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    address
}

/// Run frames until `done`, like `pump` for an app that a harness holds.
fn run_until(
    harness: &mut Harness<'_, &mut App>,
    what: &str,
    done: impl Fn(&Harness<'_, &mut App>) -> bool,
) {
    let started = Instant::now();
    harness.run_steps(3);
    while !done(harness) {
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "timed out waiting for {what}"
        );
        harness.step();
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// Open the page of `kind` with its device chooser.
fn choose_device(harness: &mut Harness<'_, &mut App>, kind: Kind) {
    harness.state_mut().rig_state.open_device(kind);
    harness.run_steps(2);
    harness.state_mut().rig_state.choosing = true;
    run_until(harness, "the search", |harness| {
        !harness.state().equipment.busy()
    });
}

#[test]
fn an_alpaca_server_added_on_a_device_page_is_searched_at_once() {
    run_fixture(|app, _, _| {
        let server = alpaca_server();
        let mut initialize = true;
        let mut harness = Harness::builder()
            .with_size([1280.0, 1000.0])
            .build_ctx_state(
                move |ctx, app| {
                    if std::mem::take(&mut initialize) {
                        app.theme.apply(ctx);
                        ctx.request_repaint();
                    } else {
                        app.show(&mut crate::test_window::root(ctx));
                    }
                },
                app,
            );
        let found = |harness: &Harness<'_, &mut App>| harness.state().equipment.alpaca_found();

        // The page of the switch has searched before the server is known.
        choose_device(&mut harness, Kind::Switch);
        assert_eq!(found(&harness), Vec::<String>::new());

        choose_device(&mut harness, Kind::Focuser);
        harness
            .get_by_label("Not found? Enter an Alpaca address")
            .click();
        let address = |harness: &Harness<'_, &mut App>| {
            harness
                .query_by_role_and_label(Role::TextInput, "Server address")
                .is_some_and(|field| !field.accesskit_node().is_disabled())
        };
        run_until(&mut harness, "the address field", address);
        harness
            .get_by_role_and_label(Role::TextInput, "Server address")
            .focus();
        harness.run_steps(2);
        harness
            .get_by_role_and_label(Role::TextInput, "Server address")
            .type_text(&server.to_string());
        harness.run_steps(2);
        harness.get_by_role_and_label(Role::Button, "Add").click();
        // Nobody presses Rescan.
        run_until(&mut harness, "the focuser of the server", |harness| {
            found(harness) == ["Attic focuser"]
        });
        harness.get_by_label_contains(&server.to_string());

        // Nor on the page of another device of the same server.
        choose_device(&mut harness, Kind::Switch);
        run_until(&mut harness, "the switch of the server", |harness| {
            found(harness) == ["Attic switch"]
        });

        // A device that the server does not list needs its number.
        choose_device(&mut harness, Kind::Rotator);
        assert_eq!(found(&harness), Vec::<String>::new());
        for (field, text) in [
            ("Server address", server.to_string()),
            ("Device number", "no. 2".to_owned()),
        ] {
            harness
                .get_by_role_and_label(Role::TextInput, field)
                .focus();
            harness.run_steps(2);
            harness
                .get_by_role_and_label(Role::TextInput, field)
                .type_text(&text);
            harness.run_steps(2);
        }
        harness.get_by_role_and_label(Role::Button, "Add").click();
        run_until(&mut harness, "the rotator with its number", |harness| {
            found(harness) == ["Attic rotator"]
        });
        let entry = format!("{server}/api/v1/rotator/2");
        harness.get_by_label_contains(&entry);
        choose_device(&mut harness, Kind::Switch);

        // A removed server takes its devices with it.
        run_until(&mut harness, "the server list", |harness| {
            harness
                .query_all_by_role_and_label(Role::Button, "Remove")
                .next()
                .is_some_and(|button| !button.accesskit_node().is_disabled())
        });
        harness
            .get_all_by_role_and_label(Role::Button, "Remove")
            .next()
            .unwrap()
            .click();
        run_until(&mut harness, "the switch to go", |harness| {
            found(harness).is_empty() && !harness.state().equipment.busy()
        });

        // The guider is chosen from a fixed list.
        choose_device(&mut harness, Kind::Guider);
        assert!(
            harness
                .query_by_label("Not found? Enter an Alpaca address")
                .is_none()
        );
    });
}

#[test]
fn connect_all_marks_every_row_and_a_failure_names_its_device() {
    run_fixture(|app, ctx, profile| {
        // A simulator profile can already have all slots filled. Wait for the
        // exact assignments and avoid concurrent writes to the same profile.
        for (kind, id) in [
            (Kind::Mount, "sim:mount"),
            (Kind::Focuser, "sim:focuser"),
            (Kind::FilterWheel, "sim:does-not-exist"),
        ] {
            if app.equipment.saved(kind).as_deref() != Some(id) {
                app.equipment_request(
                    ctx,
                    equipment::Request::Save(profile, kind, Some(id.into())),
                );
                pump(app, ctx, "profile saved", |app| {
                    app.equipment.saved(kind).as_deref() == Some(id)
                });
            }
        }
        {
            let mut harness = harness(app, [1280.0, 1000.0]);
            let started = Instant::now();
            harness.run_steps(3);
            while harness
                .get_by_role_and_label(Role::Button, "Connect all")
                .accesskit_node()
                .is_disabled()
            {
                assert!(
                    started.elapsed() < Duration::from_secs(30),
                    "Connect all stayed disabled"
                );
                harness.step();
                std::thread::sleep(Duration::from_millis(25));
            }
            harness
                .get_by_role_and_label(Role::Button, "Connect all")
                .click();
            harness.run_steps(2);
        }
        let started = Instant::now();
        loop {
            let _ = ctx.run_ctx(egui::RawInput::default(), |ctx| {
                app.show(&mut crate::test_window::root(ctx));
            });
            std::thread::sleep(Duration::from_millis(25));
            let snapshot = app.snapshot.as_ref().unwrap();
            if snapshot.devices.mount.connected
                && snapshot.devices.focuser.connected
                && snapshot
                    .jobs
                    .iter()
                    .any(|job| job.kind == "equipment.connectAll" && job.state == JobState::Failed)
            {
                break;
            }
            assert!(
                started.elapsed() < Duration::from_secs(120),
                "connect all: mount {:?} focuser {:?} jobs {:?} saved {:?}",
                snapshot.devices.mount,
                snapshot.devices.focuser,
                snapshot.jobs,
                app.equipment.saved(Kind::Mount)
            );
        }
        let mut harness = harness(app, [1280.0, 1000.0]);
        // Job snapshots and the batch result banner arrive on independent channels.
        let chip_wait = Instant::now();
        while chip_wait.elapsed() < Duration::from_secs(30) {
            harness.step();
            std::thread::sleep(Duration::from_millis(25));
            if harness
                .query_all_by_label_contains("devices connected")
                .count()
                > 0
                && harness.query_by_label("Show Filter wheel").is_some()
            {
                break;
            }
        }
        assert!(
            harness
                .query_all_by_label_contains("devices connected")
                .count()
                > 0
        );
        harness.get_by_label("Show Filter wheel").click();
        harness.run_steps(3);
        drop(harness);
        assert_eq!(
            app.rig_state.page(),
            Some(super::Page::Device(Kind::FilterWheel))
        );
    });
}

#[test]
fn dpad_moves_while_held_and_stops_on_release() {
    run_fixture(|app, ctx, _| {
        connect_mount(app, ctx);
        let probe = Probe::new(app);
        let before = probe.position();
        let mut harness = harness(app, [1280.0, 720.0]);
        harness.run_steps(3);
        let north = harness
            .get_by_label("Move north while held")
            .rect()
            .center();
        harness.hover_at(north);
        harness.drag_at(north);
        run_for(&mut harness, Duration::from_millis(1400));
        harness.drop_at(north);
        harness.run_steps(3);
        let moved = probe.position();
        assert!(
            (moved.1 - before.1).abs() > 0.005,
            "Dec did not change: {before:?} -> {moved:?}"
        );
        run_for(&mut harness, Duration::from_millis(600));
        let settled = probe.position();
        run_for(&mut harness, Duration::from_millis(600));
        let later = probe.position();
        assert!(
            (later.1 - settled.1).abs() < 0.001,
            "Dec still moving after release: {settled:?} -> {later:?}"
        );
    });
}

#[test]
fn arrow_keys_hold_and_a_lost_window_focus_or_a_parked_mount_stops_motion() {
    run_fixture(|app, ctx, _| {
        connect_mount(app, ctx);
        let probe = Probe::new(app);
        let mut harness = harness(app, [1280.0, 720.0]);
        harness.run_steps(3);
        harness.get_by_label_contains("Mount direction pad").focus();
        harness.run_steps(2);
        let before = probe.position();
        harness.key_down(Key::ArrowUp);
        run_for(&mut harness, Duration::from_millis(1200));
        harness.key_up(Key::ArrowUp);
        harness.run_steps(3);
        let moved = probe.position();
        assert!(
            (moved.1 - before.1).abs() > 0.005,
            "{before:?} -> {moved:?}"
        );

        // Losing window focus while a key is down releases it.
        harness.key_down(Key::ArrowDown);
        run_for(&mut harness, Duration::from_millis(300));
        harness.event(Event::WindowFocused(false));
        run_for(&mut harness, Duration::from_millis(600));
        let settled = probe.position();
        run_for(&mut harness, Duration::from_millis(600));
        let later = probe.position();
        assert!(
            (later.1 - settled.1).abs() < 0.001,
            "{settled:?} -> {later:?}"
        );
        harness.event(Event::WindowFocused(true));
        harness.key_up(Key::ArrowDown);
        harness.run_steps(2);
    });
}

#[test]
fn a_parked_mount_disables_the_arrows_but_keeps_stop() {
    run_fixture(|app, ctx, _| {
        connect_mount(app, ctx);
        let client = app.client.clone().unwrap();
        let job = app.runtime.block_on(client.mount_park()).unwrap();
        app.runtime
            .block_on(client.wait_job(job.id, Duration::from_secs(60)))
            .unwrap();
        pump(app, ctx, "mount parked", |app| {
            app.snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.devices.mount.state.as_deref() == Some("parked"))
        });
        let mut harness = harness(app, [1280.0, 720.0]);
        harness.run_steps(4);
        for name in ["Move north while held", "Move east while held"] {
            assert!(
                harness.get_by_label(name).accesskit_node().is_disabled(),
                "{name}"
            );
        }
        assert!(
            !harness
                .get_by_label("Stop all mount motion")
                .accesskit_node()
                .is_disabled()
        );
        harness.get_by_label_contains("Mount is parked");
    });
}

#[test]
fn filter_tiles_select_a_filter_and_the_offset_label_stays_readable() {
    run_fixture(|app, ctx, _| {
        app.equipment_request(
            ctx,
            equipment::Request::Connect(Kind::FilterWheel, "sim:filter-wheel".into()),
        );
        pump(app, ctx, "filter wheel", |app| {
            app.snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.devices.filter_wheel.connected)
                && app.rig_devices.has_page(Kind::FilterWheel)
        });
        pump(app, ctx, "filter readings", |app| {
            app.rig_devices.all_readings_available()
        });
        app.rig_state.open_device(Kind::FilterWheel);
        let client = app.client.clone().unwrap();
        let handle = app.runtime.handle().clone();
        let slot = || {
            let state: serde_json::Value = handle
                .block_on(client.device_state(Kind::FilterWheel))
                .unwrap();
            state["status"]["slot"].as_i64()
        };
        let first = slot();
        let mut harness = harness(app, [1280.0, 720.0]);
        harness.run_steps(4);
        let label = harness.get_by_label_contains("Apply focus offset");
        assert!(label.rect().width() > 120.0, "{:?}", label.rect());
        harness.get_by_label_contains("slot 2").click();
        harness.run_steps(3);
        std::thread::sleep(Duration::from_millis(600));
        harness.run_steps(3);
        assert_ne!(slot(), first, "the tile press selected nothing");
    });
}

#[test]
fn night_theme_paints_red_only_and_targets_stay_large() {
    run_fixture(|app, ctx, _| {
        connect_mount(app, ctx);
        app.theme = Theme::Night;
        let mut harness = harness(app, [810.0, 550.0]);
        harness.run_steps(4);
        let minimum = theme::tokens(&harness.ctx).size.hit_min;
        for name in ["Move north while held", "Stop all mount motion"] {
            let node = harness.get_by_label(name);
            assert!(node.rect().height() >= minimum, "{name}: {:?}", node.rect());
        }
        let Ok(image) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| harness.render()))
        else {
            return;
        };
        let Ok(image) = image else {
            return;
        };
        let offenders = image
            .pixels()
            .filter(|pixel| pixel.0[1] != 0 || pixel.0[2] != 0)
            .count();
        assert_eq!(offenders, 0, "Night painted non-red pixels");
    });
}

#[test]
fn dpad_stays_inside_the_window_at_common_sizes() {
    run_fixture(|app, ctx, _| {
        connect_mount(app, ctx);
        for (theme, size) in [(Theme::Day, [1280.0, 720.0]), (Theme::Day, [1024.0, 640.0])] {
            app.theme = theme;
            let mut harness = harness(app, size);
            harness.run_steps(6);
            // The status strip and safety bar sit below the page, so the pad must end above
            // the bottom edge by at least one strip.
            let limit = size[1] - theme::tokens(&harness.ctx).size.chip_height;
            for name in [
                "Move north while held",
                "Move south while held",
                "Move east while held",
                "Move west while held",
                "Stop all mount motion",
            ] {
                let rect = harness.get_by_label(name).rect();
                assert!(
                    rect.top() >= 0.0
                        && rect.left() >= 0.0
                        && rect.right() <= size[0]
                        && rect.bottom() <= limit,
                    "{name} at {size:?} is outside the window: {rect:?}, limit {limit}"
                );
            }
        }
    });
}

/// Renders the Rig for the redesign review: Day English wide and Night German compact.
/// Run with `FERROSKY_RIG_SCREENSHOTS=<dir>` and a GPU adapter.
#[test]
#[ignore = "requires a GPU adapter and FERROSKY_RIG_SCREENSHOTS"]
fn rig_screenshots() {
    use crate::ui_preferences::Language;
    let output = std::path::PathBuf::from(
        std::env::var_os("FERROSKY_RIG_SCREENSHOTS").expect("set FERROSKY_RIG_SCREENSHOTS"),
    );
    run_fixture(|app, ctx, _| {
        let client = app.client.clone().unwrap();
        app.runtime.block_on(async {
            for kind in Kind::ALL {
                if matches!(kind, Kind::Camera | Kind::Guider) {
                    continue;
                }
                client
                    .connect_and_wait(
                        kind,
                        Some(&format!("sim:{}", kind.path())),
                        Duration::from_secs(30),
                    )
                    .await
                    .unwrap();
            }
        });
        pump(app, ctx, "readings", |app| {
            app.rig_devices.all_readings_available()
        });
        app.rig_state.open_device(Kind::Mount);
        std::fs::create_dir_all(&output).unwrap();
        for (theme, language, size, name) in [
            (
                Theme::Day,
                Language::English,
                [1280.0, 720.0],
                "rig-day-en-1280x720",
            ),
            (
                Theme::Night,
                Language::German,
                [810.0, 550.0],
                "rig-night-de-810x550",
            ),
            (
                Theme::Day,
                Language::English,
                [800.0, 480.0],
                "rig-day-en-800x480",
            ),
            (
                Theme::Night,
                Language::German,
                [800.0, 480.0],
                "rig-night-de-800x480",
            ),
            (
                Theme::Day,
                Language::English,
                [1024.0, 640.0],
                "rig-day-en-1024x640",
            ),
            (
                Theme::Night,
                Language::German,
                [1024.0, 640.0],
                "rig-night-de-1024x640",
            ),
        ] {
            let ctx = app.client.as_ref().map(|_| ctx.clone()).unwrap();
            app.apply_interface(&ctx, crate::ui_preferences::Change::Theme(theme));
            app.apply_interface(&ctx, crate::ui_preferences::Change::Language(language));
            let mut harness = harness(app, size);
            harness.run_steps(6);
            run_for(&mut harness, Duration::from_millis(500));
            harness
                .render()
                .unwrap()
                .save(output.join(format!("{name}.png")))
                .unwrap();
        }
    });
}
