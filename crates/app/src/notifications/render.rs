// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Report renderings: Markdown, a self-contained HTML page and the short notification text.

use ferrosky_proto::{ReportCloseReason, ReportTarget, SessionReport};
use std::fmt::Write as _;

fn duration(seconds: f64) -> String {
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

fn target_name(target: &ReportTarget) -> &str {
    target.name.as_deref().unwrap_or("(no target)")
}

/// Headline of the notification for a report.
pub(super) fn title(report: &SessionReport) -> String {
    let names: Vec<&str> = report.targets.iter().map(target_name).collect();
    if names.is_empty() {
        "Session report".to_owned()
    } else {
        format!("Session report: {}", names.join(", "))
    }
}

/// A few lines for a phone screen.
pub(super) fn brief(report: &SessionReport) -> String {
    let t = &report.totals;
    let mut out = format!(
        "{} light frames, {} exposure, {}.\n",
        t.lights,
        duration(t.exposure_s),
        reason(report.close_reason)
    );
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

/// The report as Markdown.
#[must_use]
pub fn markdown(report: &SessionReport) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# Session report\n");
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

fn esc(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// The report as one self-contained HTML page (no scripts, no external resources).
#[must_use]
pub fn html(report: &SessionReport) -> String {
    let t = &report.totals;
    let mut out = String::from(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>Session report</title>\
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
<style>body{font:16px/1.5 system-ui,sans-serif;max-width:46rem;margin:1rem auto;padding:0 1rem;background:#111;color:#ddd}\
table{border-collapse:collapse;width:100%}th,td{border-bottom:1px solid #444;padding:.3rem .5rem;text-align:right}\
th:first-child,td:first-child{text-align:left}h1,h2,h3{font-weight:600}</style></head><body>",
    );
    let _ = write!(
        out,
        "<h1>Session report</h1><p>{} to {} ({})</p>",
        esc(&instant(report.opened_at)),
        esc(&instant(report.closed_at)),
        esc(reason(report.close_reason))
    );
    if let Some(error) = &report.sequence_error {
        let _ = write!(
            out,
            "<p><strong>Sequence error:</strong> {}</p>",
            esc(error)
        );
    }
    let _ = write!(
        out,
        "<h2>Totals</h2><ul><li>Saved images: {}</li><li>Light frames: {}</li><li>Light exposure: {}</li><li>Median HFR: {}</li><li>Median stars per frame: {}</li></ul>",
        t.images,
        t.lights,
        esc(&duration(t.exposure_s)),
        esc(&opt(t.median_hfr_px, 2, " px")),
        esc(&opt(t.median_stars, 0, ""))
    );
    for target in &report.targets {
        let _ = write!(
            out,
            "<h3>{}</h3><p>{} frames, {}</p><table><tr><th>Filter</th><th>Frames</th><th>Exposure</th><th>Median HFR</th><th>Median stars</th></tr>",
            esc(target_name(target)),
            target.frames,
            esc(&duration(target.exposure_s))
        );
        for f in &target.filters {
            let _ = write!(
                out,
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                esc(f.filter.as_deref().unwrap_or("–")),
                f.frames,
                esc(&duration(f.exposure_s)),
                esc(&opt(f.median_hfr_px, 2, " px")),
                esc(&opt(f.median_stars, 0, ""))
            );
        }
        out.push_str("</table>");
    }
    let g = &report.guiding;
    let _ = write!(out, "<h2>Guiding</h2>");
    if g.steps == 0 {
        out.push_str("<p>No guide steps were recorded.</p>");
    } else {
        let _ = write!(
            out,
            "<p>{} steps, RMS RA / Dec / total {} / {} / {} {}, star lost {} times.</p>",
            g.steps,
            esc(&opt(g.rms_ra, 2, "")),
            esc(&opt(g.rms_dec, 2, "")),
            esc(&opt(g.rms_total, 2, "")),
            esc(&g.unit),
            g.star_lost
        );
    }
    let _ = write!(
        out,
        "<h2>Autofocus, flips and faults</h2><ul><li>Autofocus runs: {} ({} failed)</li><li>Meridian flips: {} started, {} finished, {} failed</li><li>Unsafe events: {}</li><li>Devices lost: {}</li><li>Frames not saved: {}</li><li>Failed jobs: {}</li></ul>",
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
        out.push_str("<h2>Timeline</h2><ul>");
        for event in &report.timeline {
            let _ = write!(
                out,
                "<li>{} {}</li>",
                esc(&event.at.0.strftime("%H:%M:%S").to_string()),
                esc(&event.text)
            );
        }
        out.push_str("</ul>");
    }
    out.push_str("</body></html>");
    out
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
        let page = html(&report());
        assert!(!page.contains("<script>"), "{page}");
        assert!(page.contains("&lt;script&gt;"));
        assert!(page.contains("M 31 &amp; friends"));
        assert!(page.starts_with("<!doctype html>"));
    }

    #[test]
    fn brief_fits_a_phone() {
        let text = brief(&report());
        assert!(text.contains("3 light frames"));
        assert!(text.lines().count() <= 4);
        assert_eq!(title(&report()), "Session report: M 31 & friends");
    }
}
