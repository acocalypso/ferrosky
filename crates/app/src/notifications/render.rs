// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Report renderings: Markdown and the short notification text. The page is in [`super::page`].

use ferrosky_proto::{NightUse, ReportCloseReason, ReportLanguage, ReportTarget, SessionReport};
use std::fmt::Write as _;

pub(super) fn duration(seconds: f64) -> String {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    // clamped to >= 0 and a session is hours
    let total = seconds.max(0.0).round() as u64;
    let (h, m, s) = (total / 3600, (total % 3600) / 60, total % 60);
    match (h, m) {
        (0, 0) => format!("{s} s"),
        (0, _) => format!("{m} min {s:02} s"),
        _ => format!("{h} h {m:02} min"),
    }
}

fn opt(value: Option<f64>, digits: usize, unit: &str) -> String {
    value.map_or_else(|| "–".to_owned(), |v| format!("{v:.digits$}{unit}"))
}

fn instant(ts: ferrosky_proto::Timestamp) -> String {
    ts.0.strftime("%Y-%m-%d %H:%M UTC").to_string()
}

fn reason(reason: ReportCloseReason) -> &'static str {
    match reason {
        ReportCloseReason::SequenceFinished => "sequence finished",
        ReportCloseReason::SequenceFailed => "sequence failed",
        ReportCloseReason::SequenceStopped => "sequence stopped",
        ReportCloseReason::Manual => "closed by hand",
        ReportCloseReason::Dawn => "astronomical dawn",
    }
}

pub(super) fn target_name(target: &ReportTarget) -> &str {
    target.name.as_deref().unwrap_or("(no target)")
}

/// Headline of the notification for a report.
pub(super) fn title(report: &SessionReport, language: ReportLanguage) -> String {
    let (word, unnamed) = match language {
        ReportLanguage::En => ("Night report", "(no target)"),
        ReportLanguage::De => ("Nachtbericht", "(ohne Ziel)"),
    };
    let names: Vec<&str> = report
        .targets
        .iter()
        .map(|t| t.name.as_deref().unwrap_or(unnamed))
        .collect();
    if names.is_empty() {
        word.to_owned()
    } else {
        format!("{word}: {}", names.join(", "))
    }
}

/// A few lines for a phone screen.
pub(super) fn brief(report: &SessionReport, language: ReportLanguage) -> String {
    match language {
        ReportLanguage::En => brief_en(report),
        ReportLanguage::De => brief_de(report),
    }
}

fn brief_en(report: &SessionReport) -> String {
    let t = &report.totals;
    let mut out = format!(
        "{} light frames, {} exposure, {}.\n",
        t.lights,
        duration(t.exposure_s),
        reason(report.close_reason)
    );
    if let Some(share) = report.details.as_ref().and_then(|d| d.yield_share) {
        let _ = writeln!(
            out,
            "{:.0} % of the usable time was exposure.",
            share * 100.0
        );
    }
    let _ = writeln!(
        out,
        "Median HFR {}, median stars {}.",
        opt(t.median_hfr_px, 2, " px"),
        opt(t.median_stars, 0, "")
    );
    if report.guiding.steps > 0 {
        let _ = writeln!(
            out,
            "Guiding RMS {} {} ({} star losses).",
            opt(report.guiding.rms_total, 2, ""),
            report.guiding.unit,
            report.guiding.star_lost
        );
    }
    if let Some(error) = &report.sequence_error {
        let _ = writeln!(out, "Error: {error}");
    }
    out.trim_end().to_owned()
}

fn brief_de(report: &SessionReport) -> String {
    let t = &report.totals;
    let reason = match report.close_reason {
        ReportCloseReason::SequenceFinished => "Sequenz beendet",
        ReportCloseReason::SequenceFailed => "Sequenz fehlgeschlagen",
        ReportCloseReason::SequenceStopped => "Sequenz gestoppt",
        ReportCloseReason::Manual => "von Hand beendet",
        ReportCloseReason::Dawn => "Ende mit der Dämmerung",
    };
    let number = |value: Option<f64>, digits, unit| opt(value, digits, unit).replace('.', ",");
    let mut out = format!(
        "{} Lichtbilder, {} Belichtung, {reason}.\n",
        t.lights,
        duration(t.exposure_s),
    );
    if let Some(share) = report.details.as_ref().and_then(|d| d.yield_share) {
        let _ = writeln!(
            out,
            "{:.0} % der nutzbaren Zeit wurde belichtet.",
            share * 100.0
        );
    }
    let _ = writeln!(
        out,
        "HFR im Median {}, Sterne im Median {}.",
        number(t.median_hfr_px, 2, " px"),
        number(t.median_stars, 0, "")
    );
    if report.guiding.steps > 0 {
        let unit = if report.guiding.unit == "arcsec" {
            "Bogensekunden"
        } else {
            "px"
        };
        let _ = writeln!(
            out,
            "Nachführung RMS {} {unit}, Leitstern {}-mal verloren.",
            number(report.guiding.rms_total, 2, ""),
            report.guiding.star_lost
        );
    }
    if let Some(error) = &report.sequence_error {
        let _ = writeln!(out, "Fehler: {error}");
    }
    out.trim_end().to_owned()
}

fn use_name(kind: NightUse) -> &'static str {
    match kind {
        NightUse::Exposure => "Exposure",
        NightUse::Unsafe => "Unsafe conditions",
        NightUse::Offline => "Ferrosky not running",
        NightUse::Flip => "Meridian flip",
        NightUse::Autofocus => "Autofocus",
        NightUse::Centering => "Slewing and centering",
        NightUse::Guiding => "Dithering and settling",
        NightUse::Calibration => "Calibration frames",
        NightUse::Devices => "Cooling and devices",
        NightUse::Waiting => "Waiting",
        NightUse::Other => "Readout and other",
    }
}

/// The report as Markdown.
#[must_use]
pub fn markdown(report: &SessionReport) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# Night report\n");
    let _ = writeln!(
        out,
        "{} to {} ({})\n",
        instant(report.opened_at),
        instant(report.closed_at),
        reason(report.close_reason)
    );
    if let Some(error) = &report.sequence_error {
        let _ = writeln!(out, "**Sequence error:** {error}\n");
    }
    let t = &report.totals;
    let _ = writeln!(out, "## Totals\n");
    let _ = writeln!(out, "- Saved images: {}", t.images);
    let _ = writeln!(out, "- Light frames: {}", t.lights);
    let _ = writeln!(out, "- Light exposure: {}", duration(t.exposure_s));
    let _ = writeln!(out, "- Median HFR: {}", opt(t.median_hfr_px, 2, " px"));
    let _ = writeln!(
        out,
        "- Median stars per frame: {}",
        opt(t.median_stars, 0, "")
    );
    if !t.frame_types.is_empty() {
        let kinds: Vec<String> = t
            .frame_types
            .iter()
            .map(|(k, n)| format!("{n} {k}"))
            .collect();
        let _ = writeln!(out, "- Frame types: {}", kinds.join(", "));
    }
    markdown_time(&mut out, report);
    markdown_targets(&mut out, report);
    let g = &report.guiding;
    let _ = writeln!(out, "## Guiding\n");
    if g.steps == 0 {
        let _ = writeln!(out, "No guide steps were recorded.");
    } else {
        let _ = writeln!(
            out,
            "- Steps: {}\n- RMS RA / Dec / total: {} / {} / {} {}\n- Star lost: {}",
            g.steps,
            opt(g.rms_ra, 2, ""),
            opt(g.rms_dec, 2, ""),
            opt(g.rms_total, 2, ""),
            g.unit,
            g.star_lost
        );
    }
    let _ = writeln!(out, "\n## Autofocus, flips and faults\n");
    let _ = writeln!(
        out,
        "- Autofocus runs: {} ({} failed)\n- Meridian flips: {} started, {} finished, {} failed\n- Unsafe events: {}\n- Devices lost: {}\n- Frames not saved: {}\n- Failed jobs: {}",
        report.autofocus.runs,
        report.autofocus.failed,
        report.flips.started,
        report.flips.finished,
        report.flips.failed,
        report.safety.unsafe_events,
        report.safety.devices_lost,
        report.safety.save_failures,
        report.safety.job_failures
    );
    if !report.timeline.is_empty() {
        let _ = writeln!(out, "\n## Timeline\n");
        for event in &report.timeline {
            let _ = writeln!(out, "- {} {}", event.at.0.strftime("%H:%M:%S"), event.text);
        }
    }
    out
}

/// What the time of the night went into.
fn markdown_time(out: &mut String, report: &SessionReport) {
    if let Some(details) = &report.details {
        if let Some(share) = details.yield_share {
            let _ = writeln!(
                out,
                "- Exposure share of the usable time: {:.0} %",
                share * 100.0
            );
        }
        let _ = writeln!(out, "\n## What the time went into\n");
        let _ = writeln!(out, "| | Time | Count |\n|---|---:|---:|");
        for time in details.time.iter().filter(|t| t.seconds >= 1.0) {
            let _ = writeln!(
                out,
                "| {} | {} | {} |",
                use_name(time.kind),
                duration(time.seconds),
                time.count
            );
        }
    }
}

/// A table of filters for each target.
fn markdown_targets(out: &mut String, report: &SessionReport) {
    if !report.targets.is_empty() {
        let _ = writeln!(out, "\n## Targets\n");
    }
    for target in &report.targets {
        let _ = writeln!(
            out,
            "### {}\n\n{} frames, {}\n",
            target_name(target),
            target.frames,
            duration(target.exposure_s)
        );
        let _ = writeln!(
            out,
            "| Filter | Frames | Exposure | Median HFR | Median stars |"
        );
        let _ = writeln!(out, "|---|---:|---:|---:|---:|");
        for f in &target.filters {
            let _ = writeln!(
                out,
                "| {} | {} | {} | {} | {} |",
                f.filter.as_deref().unwrap_or("–"),
                f.frames,
                duration(f.exposure_s),
                opt(f.median_hfr_px, 2, " px"),
                opt(f.median_stars, 0, "")
            );
        }
        out.push('\n');
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrosky_proto::*;
    use std::collections::BTreeMap;

    fn report() -> SessionReport {
        SessionReport {
            id: uuid::Uuid::now_v7(),
            opened_at: Timestamp(jiff::Timestamp::UNIX_EPOCH),
            closed_at: Timestamp(jiff::Timestamp::UNIX_EPOCH),
            close_reason: ReportCloseReason::SequenceFailed,
            sequence_runs: 1,
            sequence_error: Some("<script>alert(1)</script>".into()),
            totals: ReportTotals {
                images: 3,
                lights: 3,
                exposure_s: 7380.0,
                median_hfr_px: Some(2.345),
                median_stars: None,
                frame_types: BTreeMap::from([("light".to_owned(), 3)]),
            },
            targets: vec![ReportTarget {
                name: Some("M 31 & friends".into()),
                frames: 3,
                exposure_s: 7380.0,
                filters: vec![ReportFilter {
                    filter: Some("L".into()),
                    frames: 3,
                    exposure_s: 7380.0,
                    median_hfr_px: Some(2.3),
                    median_stars: Some(120.0),
                }],
            }],
            guiding: ReportGuiding {
                steps: 0,
                rms_ra: None,
                rms_dec: None,
                rms_total: None,
                unit: "px".into(),
                star_lost: 0,
            },
            autofocus: ReportAutofocus::default(),
            flips: ReportFlips::default(),
            safety: ReportSafety::default(),
            timeline: vec![],
            last_image_id: None,
            details: None,
        }
    }

    #[test]
    fn markdown_has_the_numbers() {
        let text = markdown(&report());
        assert!(text.contains("- Light exposure: 2 h 03 min"), "{text}");
        assert!(
            text.contains("| L | 3 | 2 h 03 min | 2.30 px | 120 |"),
            "{text}"
        );
        assert!(text.contains("### M 31 & friends"));
    }

    #[test]
    fn html_escapes_everything() {
        let page = super::super::page::html(&report(), &[], ReportLanguage::En);
        assert!(!page.contains("<script>"), "{page}");
        assert!(page.contains("&lt;script&gt;"));
        assert!(page.contains("M 31 &amp; friends"));
        assert!(page.starts_with("<!doctype html>"));
    }

    #[test]
    fn brief_fits_a_phone() {
        let text = brief(&report(), ReportLanguage::En);
        assert!(text.contains("3 light frames"));
        assert!(text.lines().count() <= 4);
        assert_eq!(
            title(&report(), ReportLanguage::En),
            "Night report: M 31 & friends"
        );
        let text = brief(&report(), ReportLanguage::De);
        assert!(text.contains("HFR im Median 2,35 px"), "{text}");
        assert_eq!(
            title(&report(), ReportLanguage::De),
            "Nachtbericht: M 31 & friends"
        );
    }
}
