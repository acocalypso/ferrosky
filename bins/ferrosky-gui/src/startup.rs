// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! What happens when the desktop app cannot start or crashes. It has no console, so without a
//! message the person only sees that nothing happens.

use crate::diagnostics;
use crate::i18n::tr;
use crate::ui_preferences::{Language, Preferences};
use std::error::Error;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::process::ExitCode;

/// Set for the second attempt, which draws without the graphics card.
const SOFTWARE: &str = "FERROSKY_SOFTWARE_GRAPHICS";

/// Run the app and show a message when it ends with an error or a panic.
pub(super) fn guard(run: impl FnOnce() -> Result<(), Box<dyn Error>>) -> ExitCode {
    // The panic hook has already written the report when this returns.
    let (reason, graphics) = match catch_unwind(AssertUnwindSafe(run)) {
        Ok(Ok(())) => return ExitCode::SUCCESS,
        Ok(Err(error)) => {
            let graphics = is_graphics(error.as_ref());
            write_report(&error.to_string());
            (error.to_string(), graphics)
        }
        Err(payload) => (panic_text(payload.as_ref()), false),
    };
    eprintln!("ferrosky-gui: {reason}");
    if graphics && !software() && restart_with_software() {
        return ExitCode::SUCCESS;
    }
    let language = Preferences::load().map_or_else(|_| Language::default(), |p| p.language);
    let folder = diagnostics::crash_dir().display().to_string();
    let text = if graphics {
        tr!(
            language,
            "app-start-graphics",
            reason = reason,
            folder = folder
        )
    } else {
        tr!(
            language,
            "app-start-failed",
            reason = reason,
            folder = folder
        )
    };
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title("Ferrosky")
        .set_description(text)
        .show();
    ExitCode::FAILURE
}

/// Whether this start draws without the graphics card.
pub(super) fn software() -> bool {
    std::env::var_os(SOFTWARE).is_some()
}

/// Start the app again with software drawing: Windows has it built in, Linux through Mesa.
fn restart_with_software() -> bool {
    std::env::current_exe().is_ok_and(|program| {
        std::process::Command::new(program)
            .args(std::env::args_os().skip(1))
            .env(SOFTWARE, "1")
            .spawn()
            .is_ok()
    })
}

fn is_graphics(error: &(dyn Error + 'static)) -> bool {
    matches!(
        error.downcast_ref::<eframe::Error>(),
        Some(eframe::Error::Wgpu(_))
    )
}

fn panic_text(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|text| (*text).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown error".to_owned())
}

/// Keep the reason beside the crash reports, so that it reaches a diagnostics bundle.
fn write_report(reason: &str) {
    let text = ferrosky_app::diagnostics::panic::report_text(reason, None, Some("main"), "");
    let _ = ferrosky_app::diagnostics::panic::write_report(
        &diagnostics::crash_dir(),
        &text,
        jiff::Timestamp::now(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panic_payload_becomes_readable() {
        assert_eq!(panic_text(&"no style"), "no style");
        assert_eq!(panic_text(&String::from("no window")), "no window");
        assert_eq!(panic_text(&7_u8), "unknown error");
    }

    #[test]
    fn only_a_graphics_error_draws_in_software() {
        let graphics = eframe::Error::Wgpu(eframe::egui_wgpu::WgpuError::NoSurfaceFormatsAvailable);
        assert!(is_graphics(&graphics));
        assert!(!is_graphics(&std::io::Error::other("no folder")));
    }
}
