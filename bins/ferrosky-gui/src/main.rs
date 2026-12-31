// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Native Ferrosky workstation.

// `ClientError` embeds the RFC 9457 `Problem` by value, as in `ferrosky-client`.
#![allow(clippy::result_large_err)]
#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

mod access_password;
mod alpaca_hosts;
mod analysis;
mod app;
mod browse_bench;
mod capture;
mod coach;
mod desktop;
mod desktop_update;
mod devices;
mod diagnostics;
mod equipment;
mod equipment_discovery;
mod flats;
mod focus;
mod group;
mod guide_log;
mod guiding_controls;
mod host_load;
mod i18n;
mod incidents;
mod launch;
mod network;
mod nights;
mod nina_import;
mod observatory_open;
mod path_picker;
mod platform;
mod plot_series;
mod plugins;
mod polar;
mod prompts;
mod remote;
mod scheduler;
mod sequence;
mod session_end;
mod settings_panel;
mod setup;
mod shell;
mod solver_settings;
mod startup;
mod surveys;
mod targets;
#[cfg(test)]
mod test_window;
mod theme;
mod ui_preferences;
mod viewer;

use eframe::egui;

fn main() -> std::process::ExitCode {
    startup::guard(run)
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    // An invalid flag opens the connection screen with the message instead of failing
    // silently in a windowed process without a console.
    let flag = match launch::parse(std::env::args().skip(1)) {
        Ok(launch::Command::Help) => {
            println!("{}", launch::USAGE);
            return Ok(());
        }
        Ok(launch::Command::Version) => {
            println!("ferrosky-gui {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        Ok(launch::Command::Run(flag)) => Ok(flag),
        Err(error) => Err(error),
    };
    ferrosky_app::diagnostics::install_panic_hook(diagnostics::crash_dir());
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Wgpu,
        wgpu_options: eframe::egui_wgpu::WgpuConfiguration {
            wgpu_setup: ferrosky_atlas::gpu_setup(startup::software()),
            ..Default::default()
        },
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1280.0, 720.0])
            .with_min_inner_size([800.0, 480.0])
            .with_icon(icon()),
        ..eframe::NativeOptions::default()
    };
    eframe::run_native(
        "Ferrosky",
        options,
        Box::new(move |creation| Ok(Box::new(app::App::new(creation, runtime, flag)))),
    )?;
    Ok(())
}

/// Window icon from the icon kit (colour mark on a transparent square).
fn icon() -> egui::IconData {
    const PNG: &[u8] = include_bytes!("../../../assets/icons/png/windows-linux/256.png");
    image::load_from_memory(PNG).map_or_else(
        |_| egui::IconData::default(),
        |decoded| {
            let rgba = decoded.into_rgba8();
            egui::IconData {
                width: rgba.width(),
                height: rgba.height(),
                rgba: rgba.into_raw(),
            }
        },
    )
}
