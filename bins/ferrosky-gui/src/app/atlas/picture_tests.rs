// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Framing from a picture and the choice of surveys, against a simulator daemon.

use super::{Drawer, file::Event};
use crate::app::{App, Area, InterfaceChange, tests as fixture, viewer};
use crate::test_window::BuildCtx;
use crate::{theme::Theme, ui_preferences::Language};
use eframe::egui;
use egui_kittest::{
    Harness,
    kittest::Queryable,
    wgpu::{WgpuTestRenderer, create_render_state, default_wgpu_setup},
};
use ferrosky_proto::Uuid;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

const WCS: [(&str, &str); 11] = [
    ("OBJECT", "'M 81    '"),
    ("CTYPE1", "'RA---TAN'"),
    ("CTYPE2", "'DEC--TAN'"),
    ("CRVAL1", "148.888"),
    ("CRVAL2", "69.065"),
    ("CRPIX1", "32.5"),
    ("CRPIX2", "24.5"),
    // Turned by 30 degrees.
    ("CD1_1", "-0.0173205"),
    ("CD1_2", "0.01"),
    ("CD2_1", "0.01"),
    ("CD2_2", "0.0173205"),
];

fn fits(cards: &[(&str, &str)]) -> Vec<u8> {
    let fixed = [
        ("SIMPLE", "T"),
        ("BITPIX", "16"),
        ("NAXIS", "2"),
        ("NAXIS1", "64"),
        ("NAXIS2", "48"),
        ("ROWORDER", "'TOP-DOWN'"),
    ];
    let mut text = String::new();
    for (key, value) in fixed.iter().chain(cards) {
        write!(text, "{:<80}", format!("{key:<8}= {value:>20}")).unwrap();
    }
    write!(text, "{:<80}", "END").unwrap();
    let mut data = format!("{text:<width$}", width = text.len().div_ceil(2880) * 2880).into_bytes();
    for index in 0..2880 * 3 / 2 {
        let value = if index % 517 == 0 { 20_000_i16 } else { 300 };
        data.extend(value.to_be_bytes());
    }
    data
}

fn settled(app: &App) -> bool {
    app.atlas.plan.file.idle()
}

fn open(app: &mut App, ctx: &egui::Context) {
    app.shell.nav.area = Area::Atlas;
    fixture::pump_for(app, ctx, "atlas", Duration::from_secs(20), |app| {
        app.atlas.tiles.sources.len() > 1
    });
    app.atlas.drawer = Drawer::Framing;
    app.atlas.plan.open = true;
}

fn take(app: &mut App, ctx: &egui::Context, path: PathBuf) {
    app.send_picture(ctx, path);
    assert!(!settled(app));
    fixture::pump_for(app, ctx, "framing", Duration::from_secs(60), settled);
}

#[test]
fn framing_from_a_picture() {
    let (daemon, mut app, ctx, _profile, temp) = fixture::workstation_fixture();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        open(&mut app, &ctx);
        let write = |name: &str, data: &[u8]| {
            let path = temp.path().join(name);
            std::fs::write(&path, data).unwrap();
            path
        };
        take(&mut app, &ctx, write("old.fits", &fits(&WCS)));
        let panel = &app.atlas;
        let framing = panel.plan.file.framing.clone().unwrap();
        assert_eq!(framing.object_name.as_deref(), Some("M 81"));
        assert!((panel.view.center.ra_deg - 148.888).abs() < 1e-6);
        assert!((panel.view.center.dec_deg - 69.065).abs() < 1e-6);
        assert!((panel.plan.rotation - framing.position_angle_deg).abs() < 0.01);
        // 1.28 by 0.96 degrees are not the field of the simulated camera.
        let outline = panel.plan.outline(panel.sky.field).unwrap();
        assert!((outline.degrees[0] - 1.28).abs() < 1e-3);
        assert!((outline.rotation - framing.position_angle_deg).abs() < 1e-9);

        // A wrong file keeps the framing and says what is wrong.
        take(&mut app, &ctx, write("text.fits", b"text"));
        let file = &app.atlas.plan.file;
        let error = crate::i18n::reason_text("framing-file-not-fits");
        assert_eq!(file.message(), Some(error.as_str()));
        assert!(file.framing.is_some());

        // Without coordinates the simulated solver looks.
        take(&mut app, &ctx, write("plain.fits", &fits(&[])));
        assert_eq!(app.atlas.plan.file.message(), None);
        let solved = app.atlas.plan.file.framing.clone().unwrap();
        assert!(solved.solver.is_some());

        // An answer to a request that was given up changes nothing.
        app.file_reply(&ctx, Uuid::now_v7(), Event::Chosen(Some("x.fits".into())));
        assert!(settled(&app));

        // The outline goes with the framing.
        app.atlas.plan.file.forget();
        assert!(app.atlas.plan.outline(app.atlas.sky.field).is_none());
    }));
    fixture::runtime_shutdown(daemon, app);
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

#[test]
#[ignore = "requires a GPU adapter and FERROSKY_ATLAS_SCREENSHOTS"]
#[allow(clippy::mut_mut)] // the harness state is the borrowed app
fn atlas_pictures() {
    let output = PathBuf::from(
        std::env::var_os("FERROSKY_ATLAS_SCREENSHOTS")
            .expect("set FERROSKY_ATLAS_SCREENSHOTS to a local output directory"),
    );
    std::fs::create_dir_all(&output).unwrap();
    let pictures = tempfile::tempdir().unwrap();
    std::fs::create_dir(pictures.path().join("2025")).unwrap();
    std::fs::write(pictures.path().join("M 81 old.fits"), fits(&WCS)).unwrap();
    let sky = format!(
        "{}\n[files.roots]\npictures={}\n",
        crate::focus::SIMULATOR_SKY,
        serde_json::json!(pictures.path())
    );
    let (daemon, mut app, ctx, _profile, _temp) = fixture::workstation_with_sky(&sky);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        open(&mut app, &ctx);
        let gpu = create_render_state(
            default_wgpu_setup(),
            eframe::egui_wgpu::RendererOptions::PREDICTABLE,
        );
        app.max_texture = viewer::install(&gpu);
        let mut themed = false;
        let mut h = Harness::builder()
            .with_render_cursor(false)
            .renderer(WgpuTestRenderer::from_render_state(gpu))
            .with_size(egui::vec2(1900., 1000.))
            .build_ctx_state(
                move |ctx, app: &mut &mut App| {
                    if std::mem::replace(&mut themed, true) {
                        app.show(&mut crate::test_window::root(ctx));
                    } else {
                        app.theme.apply(ctx);
                        ctx.request_repaint();
                    }
                },
                &mut app,
            );
        h.run_steps(4);
        for (language, theme) in [
            (Language::German, Theme::Dark),
            (Language::English, Theme::Night),
        ] {
            let name = |step: &str| format!("{step}-{language:?}-{theme:?}").to_lowercase();
            for change in [
                InterfaceChange::Theme(theme),
                InterfaceChange::Language(language),
            ] {
                let ctx = h.ctx.clone();
                h.state_mut().apply_interface(&ctx, change);
            }
            // Off in tests; the pictures need the surveys.
            h.state_mut().atlas.tiles.online = true;
            h.state_mut().atlas.drawer = Drawer::Framing;
            shoot(&mut h, &output, &name("1-frame"));
            h.get_by_label(language.t("atlas-file-browse")).click();
            h.run_steps(3);
            h.get_by_label("pictures/").click();
            h.run_steps(3);
            shoot(&mut h, &output, &name("2-files"));
            h.get_by_label("M 81 old.fits").click();
            h.run_steps(3);
            shoot(&mut h, &output, &name("3-taken"));
            assert!(h.state().atlas.plan.file.framing.is_some());
            for id in ["2mass-color", "sdss9-color", "nsns-halpha"] {
                h.state_mut().atlas.tiles.choose(id);
                h.state_mut().atlas.drawer = Drawer::Layers;
                shoot(&mut h, &output, &name(&format!("4-{id}")));
            }
            h.state_mut().atlas.tiles.choose("dss2-color");
            h.state_mut().atlas.plan.file.forget();
        }
    }));
    fixture::runtime_shutdown(daemon, app);
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

/// One wide and one small picture; tiles come over the network.
fn shoot(h: &mut Harness<'_, &mut App>, output: &Path, name: &str) {
    for (size, label) in [([810., 550.], "small"), ([1900., 1000.], "wide")] {
        h.set_size(egui::Vec2::from(size));
        for _ in 0..160 {
            h.run_steps(1);
            std::thread::sleep(Duration::from_millis(25));
        }
        let path = output.join(format!("{name}-{label}.png"));
        h.render().unwrap().save(path).unwrap();
    }
}
