// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Pictures of the driver setup, with and without an installed INDI server.

use egui_kittest::{
    Harness,
    wgpu::{WgpuTestRenderer, create_render_state, default_wgpu_setup},
};
use serde_json::json;

use super::*;
use crate::test_window::BuildCtx as _;
use crate::theme::Theme;

fn panel(installed: bool) -> Panel {
    let mut panel = Panel {
        usb: serde_json::from_value(json!([
            {"id": "1", "vendorId": 0x03c3, "productId": 0x585c, "manufacturer": "ZWO", "product": "ASI585MC",
             "serialNumber": null, "candidates": [{"name": "ZWO ASI SDK", "backend": "native",
             "installed": installed, "install": "AUR: libasi"}]},
            {"id": "2", "vendorId": 0x067b, "productId": 0x2303, "manufacturer": "Prolific",
             "product": "USB-Serial Controller", "serialNumber": null, "candidates": []}
        ]))
        .unwrap(),
        ..Panel::default()
    };
    let config = json!({"mode": "managed", "host": "127.0.0.1", "port": 7624,
        "drivers": ["indi_ioptronv3_telescope", "indi_sx_ccd"],
        "ports": {"indi_ioptronv3_telescope": "/dev/ttyUSB0"}});
    let status = json!({"configured": installed.then(|| config.clone()), "running": installed,
        "active": installed.then_some(config), "managedSupported": true,
        "setup": {"serverInstalled": installed, "silentDrivers": if installed { json!(["indi_sx_ccd"]) } else { json!([]) },
            "installCommand": "sudo pacman -S --needed libindi",
            "proposal": {"mode": "managed", "host": "127.0.0.1", "port": 7624, "drivers": []}}});
    let drivers = json!([
        {"id": "indi_ioptronv3_telescope", "name": "iOptronV3", "family": "Telescopes", "manufacturer": "iOptron",
         "version": "1.9", "installed": installed, "models": ["iOptron CEM26", "iOptron GEM28", "iOptron GEM45"]},
        {"id": "indi_sx_ccd", "name": "SX CCD", "family": "CCDs", "manufacturer": "Starlight Xpress",
         "version": "1.15", "installed": installed, "models": ["SX CCD"]}
    ]);
    panel.indi.load(Loaded {
        status: serde_json::from_value(status).unwrap(),
        drivers: serde_json::from_value(drivers).unwrap(),
        ports: serde_json::from_value(json!([
            {"name": "/dev/ttyUSB0", "kind": "usb", "product": "USB-Serial Controller"}
        ]))
        .unwrap(),
    });
    panel.indi.find("gem");
    panel
}

#[test]
#[ignore = "requires a GPU adapter and FERROSKY_DRIVER_SCREENSHOTS"]
fn render_driver_setup() {
    let output = std::env::var_os("FERROSKY_DRIVER_SCREENSHOTS")
        .map(std::path::PathBuf::from)
        .expect("set FERROSKY_DRIVER_SCREENSHOTS to a local output directory");
    std::fs::create_dir_all(&output).unwrap();
    for (theme, language, width, height) in [
        (Theme::Dark, Language::English, 1900.0, 1000.0),
        (Theme::Day, Language::German, 810.0, 1000.0),
        (Theme::Night, Language::German, 810.0, 550.0),
    ] {
        for installed in [false, true] {
            let gpu = create_render_state(
                default_wgpu_setup(),
                eframe::egui_wgpu::RendererOptions::PREDICTABLE,
            );
            let mut fresh = true;
            let mut harness = Harness::builder()
                .with_size(egui::vec2(width, height))
                .with_render_cursor(false)
                .renderer(WgpuTestRenderer::from_render_state(gpu))
                .build_ctx_state(
                    move |ctx, state: &mut Panel| {
                        if std::mem::take(&mut fresh) {
                            theme.apply(ctx);
                            ctx.request_repaint();
                            return;
                        }
                        egui::CentralPanel::default().show(
                            &mut crate::test_window::root(ctx),
                            |ui| {
                                egui::ScrollArea::vertical().show(ui, |ui| {
                                    state.show(ui, true, &[], language);
                                });
                            },
                        );
                    },
                    panel(installed),
                );
            harness.run_steps(4);
            let frame = harness.render().unwrap();
            if theme == Theme::Night {
                assert!(frame.pixels().all(|p| p[1] == 0 && p[2] == 0));
            }
            frame
                .save(output.join(format!("{theme:?}-{width}-{installed}.png")))
                .unwrap();
        }
    }
}
