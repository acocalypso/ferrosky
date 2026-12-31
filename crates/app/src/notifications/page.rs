// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The night report as one HTML page: no scripts, no external resources, charts as inline SVG.
//! It must open from a mail, a chat or the picture folder years later, without Ferrosky.

use super::render::{duration, target_name};
use base64::Engine as _;
use bytes::Bytes;
use ferrosky_proto::{
    NightAltitude, NightDetails, NightFrame, NightQuality, NightRange, NightTarget, NightUse,
    ReportCloseReason, ReportEvent, ReportLanguage, SessionReport, Timestamp,
};
use std::fmt::Write as _;

const STYLE: &str = "\
:root{color-scheme:dark;--bg:#0f1216;--card:#181d23;--line:#2c343d;--text:#e4e8ec;--soft:#9aa6b2;--accent:#ff8a3d;--blue:#6fb7ff;--warn:#ffc35c}\
*{box-sizing:border-box}body{font:16px/1.5 system-ui,-apple-system,'Segoe UI',sans-serif;margin:0;background:var(--bg);color:var(--text)}\
main{max-width:60rem;margin:0 auto;padding:1.5rem 1rem 3rem}h1{font-size:1.7rem;margin:0}h2{font-size:1.2rem;margin:2.2rem 0 .7rem}h3{font-size:1.1rem;margin:0}\
p{margin:.4rem 0}.soft{color:var(--soft)}.warn{color:var(--warn)}.card{background:var(--card);border:1px solid var(--line);border-radius:10px;padding:1rem;margin:0 0 1rem}\
.tiles{display:grid;grid-template-columns:repeat(auto-fit,minmax(8.5rem,1fr));gap:.7rem}.tile{background:var(--card);border:1px solid var(--line);border-radius:10px;padding:.7rem .9rem}\
.tile b{display:block;font-size:1.35rem;font-weight:600}.tile span{color:var(--soft);font-size:.85rem}\
table{border-collapse:collapse;width:100%;font-variant-numeric:tabular-nums}th,td{padding:.35rem .5rem;text-align:right;border-bottom:1px solid var(--line)}th{color:var(--soft);font-weight:500;font-size:.85rem}\
th:first-child,td:first-child{text-align:left}td+td{white-space:nowrap}.names td{white-space:normal}.scroll{overflow-x:auto}svg{display:block;width:100%;height:auto}svg text{fill:var(--soft);font:12px system-ui,sans-serif}\
.legend{display:flex;flex-wrap:wrap;gap:.3rem 1rem;font-size:.85rem;margin:.5rem 0 0;padding:0;list-style:none}.legend i{display:inline-block;width:.8rem;height:.8rem;border-radius:3px;margin-right:.35rem;vertical-align:-.1rem}\
.pair{display:grid;grid-template-columns:minmax(0,1fr) minmax(0,1.4fr);gap:1rem;margin:.8rem 0}.pair img{width:100%;border-radius:8px;display:block}.pair.one{grid-template-columns:1fr}\
ul.events{list-style:none;margin:0;padding:0}ul.events li{padding:.3rem 0;border-bottom:1px solid var(--line)}time{color:var(--soft);font-variant-numeric:tabular-nums;margin-right:.6rem}\
@media(max-width:40rem){.pair{grid-template-columns:1fr}.card{padding:.7rem;overflow-x:auto}th,td{padding:.3rem .2rem;font-size:.82rem}th{font-size:.76rem}svg{min-width:30rem;overflow:visible}svg text{font-size:20px}}\
@media print{:root{color-scheme:light;--bg:#fff;--card:#fff;--line:#ccc;--text:#111;--soft:#555;--warn:#a05a00}*{print-color-adjust:exact;-webkit-print-color-adjust:exact}h2,h3{break-after:avoid}.card,svg{break-inside:avoid}}";

/// Reads one number of a frame for a chart.
type FrameValue = fn(&NightFrame) -> Option<f64>;

/// Colours of the targets in the time band, in their order.
const TARGET_COLOURS: [&str; 6] = [
    "#3f8efc", "#2fb8a6", "#a77bf3", "#5bc05b", "#e2719f", "#c9b037",
];

struct Page<'a> {
    out: String,
    language: ReportLanguage,
    offset_min: i32,
    report: &'a SessionReport,
}

/// The page. `pictures` belong to the targets, by index.
#[must_use]
pub fn html(
    report: &SessionReport,
    pictures: &[Option<Bytes>],
    language: ReportLanguage,
) -> String {
    let mut page = Page {
        out: String::with_capacity(32 * 1024),
        language,
        offset_min: report.details.as_ref().map_or(0, |d| d.utc_offset_min),
        report,
    };
    page.write(pictures);
    page.out
}

pub(super) fn esc(text: &str) -> String {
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

fn use_colour(kind: NightUse) -> &'static str {
    match kind {
        NightUse::Exposure => "#3f8efc",
        NightUse::Unsafe => "#d9534f",
        NightUse::Offline => "#5b6570",
        NightUse::Flip => "#ff8a3d",
        NightUse::Autofocus => "#ffc35c",
        NightUse::Centering => "#b58cff",
        NightUse::Guiding => "#54c6c0",
        NightUse::Calibration => "#8f9f5a",
        NightUse::Devices => "#8a7a6a",
        NightUse::Waiting => "#46505b",
        NightUse::Other => "#6d7a88",
    }
}

/// A "nice" step for about `count` grid lines over `span`.
fn grid_step(span: f64, count: f64) -> f64 {
    let raw = (span / count).max(1e-9);
    let power = 10_f64.powf(raw.log10().floor());
    let share = raw / power;
    power
        * if share <= 1.0 {
            1.0
        } else if share <= 2.0 {
            2.0
        } else if share <= 5.0 {
            5.0
        } else {
            10.0
        }
}

/// The time axis of a chart.
#[derive(Clone, Copy)]
struct Axis {
    from: f64,
    to: f64,
    left: f64,
    right: f64,
}

impl Axis {
    fn new(from: Timestamp, to: Timestamp, left: f64, right: f64) -> Self {
        let from = from.0.as_millisecond() as f64 / 1000.0;
        let to = to.0.as_millisecond() as f64 / 1000.0;
        Self {
            from,
            to: to.max(from + 1.0),
            left,
            right,
        }
    }

    fn x(&self, at: Timestamp) -> f64 {
        let at = at.0.as_millisecond() as f64 / 1000.0;
        let share = ((at - self.from) / (self.to - self.from)).clamp(0.0, 1.0);
        self.left + share * (self.right - self.left)
    }
}

impl Page<'_> {
    fn t(&self, en: &'static str, de: &'static str) -> &'static str {
        match self.language {
            ReportLanguage::En => en,
            ReportLanguage::De => de,
        }
    }

    /// A number with the decimal separator of the language.
    fn number(&self, value: f64, digits: usize) -> String {
        let text = format!("{value:.digits$}");
        match self.language {
            ReportLanguage::En => text,
            ReportLanguage::De => text.replace('.', ","),
        }
    }

    fn some(&self, value: Option<f64>, digits: usize, unit: &str) -> String {
        value.map_or_else(
            || "-".to_owned(),
            |v| format!("{}{unit}", self.number(v, digits)),
        )
    }

    fn local(&self, at: Timestamp, format: &str) -> String {
        jiff::tz::Offset::from_seconds(self.offset_min * 60).map_or_else(
            |_| at.0.strftime(format).to_string(),
            |offset| offset.to_datetime(at.0).strftime(format).to_string(),
        )
    }

    fn clock(&self, at: Timestamp) -> String {
        self.local(at, "%H:%M")
    }

    fn date(&self, at: Timestamp) -> String {
        self.local(at, self.t("%Y-%m-%d", "%d.%m.%Y"))
    }

    fn use_name(&self, kind: NightUse) -> &'static str {
        match kind {
            NightUse::Exposure => self.t("Exposure", "Belichtung"),
            NightUse::Unsafe => self.t("Unsafe conditions", "Unsichere Bedingungen"),
            NightUse::Offline => self.t("Ferrosky not running", "Ferrosky lief nicht"),
            NightUse::Flip => self.t("Meridian flip", "Meridianflip"),
            NightUse::Autofocus => self.t("Autofocus", "Autofokus"),
            NightUse::Centering => self.t("Slewing and centering", "Anfahren und Zentrieren"),
            NightUse::Guiding => self.t("Dithering and settling", "Dithern und Einschwingen"),
            NightUse::Calibration => self.t("Calibration frames", "Kalibrierbilder"),
            NightUse::Devices => self.t("Cooling and devices", "Kühlung und Geräte"),
            NightUse::Waiting => self.t("Waiting", "Warten"),
            NightUse::Other => self.t("Readout and other", "Auslesen und Übriges"),
        }
    }

    fn reason(&self) -> &'static str {
        match self.report.close_reason {
            ReportCloseReason::SequenceFinished => {
                self.t("The sequence finished.", "Die Sequenz lief bis zum Ende.")
            }
            ReportCloseReason::SequenceFailed => {
                self.t("The sequence failed.", "Die Sequenz ist fehlgeschlagen.")
            }
            ReportCloseReason::SequenceStopped => {
                self.t("The sequence was stopped.", "Die Sequenz wurde gestoppt.")
            }
            ReportCloseReason::Manual => self.t(
                "The session was closed by hand.",
                "Die Nacht wurde von Hand beendet.",
            ),
            ReportCloseReason::Dawn => self.t(
                "The session ended at astronomical dawn.",
                "Die Nacht endete mit der astronomischen Dämmerung.",
            ),
        }
    }

    fn event_name(&self, event: &ReportEvent) -> &'static str {
        match event.kind.as_str() {
            "autofocus" => self.t("Autofocus failed", "Autofokus fehlgeschlagen"),
            "flip" if event.flipped() => self.t("Meridian flip done", "Meridianflip ausgeführt"),
            "flip" => self.t("Meridian flip failed", "Meridianflip fehlgeschlagen"),
            "recenterFailed" => self.t(
                "Not centered after the meridian flip",
                "Nach dem Meridianflip nicht zentriert",
            ),
            "diskLow" => self.t("Little free space", "Wenig Speicherplatz"),
            "domeReopened" => self.t("The dome opened again", "Die Kuppel wurde wieder geöffnet"),
            "guidingLost" => self.t("Guide star lost", "Leitstern verloren"),
            "deviceLost" => self.t("Device lost", "Gerät verloren"),
            "safetyUnsafe" => self.t("Unsafe conditions", "Unsichere Bedingungen"),
            "imageSaveFailed" => self.t("Frame not saved", "Bild nicht gespeichert"),
            "interrupted" => self.t("Ferrosky was started again", "Ferrosky wurde neu gestartet"),
            _ => self.t("Error", "Fehler"),
        }
    }

    fn write(&mut self, pictures: &[Option<Bytes>]) {
        let report = self.report;
        let title = self.t("Night report", "Nachtbericht");
        let _ = write!(
            self.out,
            "<!doctype html><html lang=\"{}\"><head><meta charset=\"utf-8\"><title>{title} {}</title>\
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><style>{STYLE}</style></head><body><main>",
            self.t("en", "de"),
            esc(&self.date(report.opened_at)),
        );
        let _ = write!(
            self.out,
            "<h1>{title}, {}</h1><p class=\"soft\">{} - {} ({}). {}</p>",
            esc(&self.date(report.opened_at)),
            self.clock(report.opened_at),
            self.clock(report.closed_at),
            esc(&duration(length(report.opened_at, report.closed_at))),
            self.reason(),
        );
        if let Some(error) = &report.sequence_error {
            let _ = write!(
                self.out,
                "<p class=\"warn\">{}: {}</p>",
                self.t("Error", "Fehler"),
                esc(error)
            );
        }
        self.tiles();
        if let Some(details) = report.details.as_deref() {
            self.course(details);
        }
        self.targets(pictures);
        if let Some(details) = report.details.as_deref() {
            self.charts(details);
            self.suspects(details);
        }
        self.events();
        if let Some(details) = report.details.as_deref() {
            self.equipment(details);
        }
        let _ = write!(
            self.out,
            "<p class=\"soft\">Ferrosky {}</p></main></body></html>",
            env!("CARGO_PKG_VERSION")
        );
    }

    fn tile(&mut self, value: &str, label: &str) {
        let _ = write!(
            self.out,
            "<div class=\"tile\"><b>{}</b><span>{}</span></div>",
            esc(value),
            esc(label)
        );
    }

    fn tiles(&mut self) {
        let report = self.report;
        let totals = &report.totals;
        self.out.push_str("<div class=\"tiles\">");
        let label = self.t("light frames", "Lichtbilder");
        self.tile(&totals.lights.to_string(), label);
        let label = self.t("exposure", "Belichtungszeit");
        self.tile(&duration(totals.exposure_s), label);
        if let Some(share) = report.details.as_ref().and_then(|d| d.yield_share) {
            let text = format!("{} %", self.number(share * 100.0, 0));
            let label = self.t("share of the usable time", "Anteil der nutzbaren Zeit");
            self.tile(&text, label);
        }
        if let Some(hfr) = totals.median_hfr_px {
            let text = format!("{} px", self.number(hfr, 2));
            let label = self.t("HFR (median)", "HFR (Median)");
            self.tile(&text, label);
        }
        if let Some(range) = report.details.as_ref().and_then(|d| d.quality.fwhm_px) {
            let text = format!("{} px", self.number(range.median, 2));
            let label = self.t("FWHM (median)", "FWHM (Median)");
            self.tile(&text, label);
        }
        if let Some(rms) = report.guiding.rms_total {
            let unit = if report.guiding.unit == "arcsec" {
                "\u{2033}"
            } else {
                " px"
            };
            let text = format!("{}{unit}", self.number(rms, 2));
            let label = self.t("guiding (RMS)", "Nachführung (RMS)");
            self.tile(&text, label);
        }
        if report.autofocus.runs + report.autofocus.failed > 0 {
            let text = if report.autofocus.failed == 0 {
                report.autofocus.runs.to_string()
            } else {
                format!(
                    "{} ({} {})",
                    report.autofocus.runs,
                    report.autofocus.failed,
                    self.t("failed", "fehlgeschlagen")
                )
            };
            let label = self.t("autofocus runs", "Autofokusläufe");
            self.tile(&text, label);
        }
        self.out.push_str("</div>");
    }

    fn target_label(&self, index: usize) -> String {
        self.report
            .targets
            .get(index)
            .map_or_else(String::new, |t| {
                if t.name.is_some() {
                    target_name(t).to_owned()
                } else {
                    self.t("(no target)", "(ohne Ziel)").to_owned()
                }
            })
    }

    /// The band of the night and the table of what its time went into.
    fn course(&mut self, details: &NightDetails) {
        let (Some(first), Some(last)) = (details.spans.first(), details.spans.last()) else {
            return;
        };
        let heading = self.t("The night", "Verlauf der Nacht");
        let _ = write!(self.out, "<h2>{heading}</h2><div class=\"card\">");
        let axis = Axis::new(first.from, last.to, 8.0, 892.0);
        let _ = write!(
            self.out,
            "<svg viewBox=\"0 0 900 78\" role=\"img\" aria-label=\"{heading}\">"
        );
        for span in &details.spans {
            let (from, to) = (axis.x(span.from), axis.x(span.to));
            let (colour, name) = match span.target {
                Some(target) if span.kind == NightUse::Exposure => (
                    TARGET_COLOURS[target as usize % TARGET_COLOURS.len()],
                    self.target_label(target as usize),
                ),
                _ => (use_colour(span.kind), self.use_name(span.kind).to_owned()),
            };
            let _ = write!(
                self.out,
                "<rect x=\"{from:.1}\" y=\"8\" width=\"{:.1}\" height=\"40\" fill=\"{colour}\"><title>{} {}-{}</title></rect>",
                (to - from).max(0.6),
                esc(&name),
                self.clock(span.from),
                self.clock(span.to)
            );
        }
        for focus in &details.autofocus {
            let x = axis.x(focus.at);
            let _ = write!(
                self.out,
                "<path d=\"M{:.1} 0h8l-4 8z\" fill=\"{}\"><title>{} {}</title></path>",
                x - 4.0,
                use_colour(NightUse::Autofocus),
                self.use_name(NightUse::Autofocus),
                self.clock(focus.at)
            );
        }
        self.hours(axis, 48.0, 54.0, 70.0);
        self.out.push_str("</svg><ul class=\"legend\">");
        let targets = self.report.targets.len();
        for (index, colour) in TARGET_COLOURS.iter().enumerate().take(targets) {
            let _ = write!(
                self.out,
                "<li><i style=\"background:{}\"></i>{}</li>",
                colour,
                esc(&self.target_label(index))
            );
        }
        let mut kinds: Vec<NightUse> = details
            .spans
            .iter()
            .map(|s| s.kind)
            .filter(|kind| *kind != NightUse::Exposure)
            .collect();
        kinds.sort_unstable();
        kinds.dedup();
        for kind in kinds {
            let _ = write!(
                self.out,
                "<li><i style=\"background:{}\"></i>{}</li>",
                use_colour(kind),
                self.use_name(kind)
            );
        }
        self.out.push_str("</ul></div>");

        let total: f64 = details.time.iter().map(|t| t.seconds).sum();
        let _ = write!(
            self.out,
            "<div class=\"card scroll\"><table><tr><th>{}</th><th>{}</th><th>{}</th><th>{}</th><th>{}</th></tr>",
            self.t("What the time went into", "Wofür die Zeit gebraucht wurde"),
            self.t("Time", "Zeit"),
            self.t("Share", "Anteil"),
            self.t("Count", "Anzahl"),
            self.t("On average", "Im Mittel"),
        );
        for time in details.time.iter().filter(|t| t.seconds >= 1.0) {
            let (count, mean) = if time.count == 0 {
                ("-".to_owned(), "-".to_owned())
            } else {
                (
                    time.count.to_string(),
                    duration(time.seconds / f64::from(time.count)),
                )
            };
            let _ = write!(
                self.out,
                "<tr><td>{}</td><td>{}</td><td>{} %</td><td>{count}</td><td>{mean}</td></tr>",
                self.use_name(time.kind),
                duration(time.seconds),
                self.number(100.0 * time.seconds / total.max(1.0), 1),
            );
        }
        self.out.push_str("</table></div>");
    }

    /// Hour marks of a time axis from `top` to `bottom`, with labels at `text`.
    fn hours(&mut self, axis: Axis, top: f64, bottom: f64, text: f64) {
        let span = axis.to - axis.from;
        let step = [900.0, 1800.0, 3600.0, 7200.0, 14_400.0]
            .into_iter()
            .find(|step| span / step <= 9.0)
            .unwrap_or(28_800.0);
        let offset = f64::from(self.offset_min) * 60.0;
        let mut at = ((axis.from + offset) / step).ceil() * step - offset;
        while at <= axis.to {
            #[allow(clippy::cast_possible_truncation)] // Seconds of a date.
            let Ok(stamp) = jiff::Timestamp::from_second(at.round() as i64) else {
                return;
            };
            let x = axis.x(Timestamp(stamp));
            let _ = write!(
                self.out,
                "<path d=\"M{x:.1} {top}V{bottom}\" stroke=\"var(--line)\"/><text x=\"{:.1}\" y=\"{text}\" text-anchor=\"middle\">{}</text>",
                x.clamp(axis.left.max(18.0), axis.right.min(882.0)),
                self.clock(Timestamp(stamp))
            );
            at += step;
        }
    }

    fn targets(&mut self, pictures: &[Option<Bytes>]) {
        let report = self.report;
        if report.targets.is_empty() {
            return;
        }
        let _ = write!(self.out, "<h2>{}</h2>", self.t("Targets", "Ziele"));
        for (index, target) in report.targets.iter().enumerate() {
            let details = report
                .details
                .as_ref()
                .and_then(|details| details.targets.get(index));
            let _ = write!(
                self.out,
                "<div class=\"card\"><h3>{}</h3>",
                esc(&self.target_label(index))
            );
            if let Some(details) = details {
                self.target_line(details);
            }
            self.target_pictures(details, pictures.get(index).and_then(Option::as_ref));
            let _ = write!(
                self.out,
                "<div class=\"scroll\"><table><tr><th>{}</th><th>{}</th><th>{}</th><th>HFR</th><th>{}</th><th>{}</th></tr>",
                self.t("Filter", "Filter"),
                self.t("Frames", "Bilder"),
                self.t("Exposure", "Belichtung"),
                self.t("Stars", "Sterne"),
                self.t("All nights", "Alle Nächte"),
            );
            for filter in &target.filters {
                let all = details.and_then(|d| {
                    let name = filter.filter.as_deref().unwrap_or_default();
                    d.total_by_filter
                        .iter()
                        .find(|(known, _)| known.eq_ignore_ascii_case(name))
                        .map(|(_, seconds)| *seconds)
                });
                let _ = write!(
                    self.out,
                    "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                    esc(filter.filter.as_deref().unwrap_or("-")),
                    filter.frames,
                    duration(filter.exposure_s),
                    self.some(filter.median_hfr_px, 2, " px"),
                    self.some(filter.median_stars, 0, ""),
                    all.map_or_else(|| "-".to_owned(), duration),
                );
            }
            let _ = write!(
                self.out,
                "<tr><td><strong>{}</strong></td><td>{}</td><td>{}</td><td></td><td></td><td>{}</td></tr></table></div>",
                self.t("Total", "Summe"),
                target.frames,
                duration(target.exposure_s),
                details.map_or_else(|| "-".to_owned(), |d| duration(d.total_exposure_s)),
            );
            if let Some(details) = details {
                self.quality(&details.quality);
                self.history(details);
            }
            self.out.push_str("</div>");
        }
    }

    fn target_line(&mut self, target: &NightTarget) {
        let mut parts = vec![format!(
            "{} - {}",
            self.clock(target.first_at),
            self.clock(target.last_at)
        )];
        if let (Some(ra), Some(dec)) = (target.ra_deg, target.dec_deg) {
            parts.push(format!("{} {}", right_ascension(ra), declination(dec)));
        }
        if let Some(angle) = target.position_angle_deg {
            parts.push(format!(
                "{} {}\u{b0}",
                self.t("position angle", "Positionswinkel"),
                self.number(angle, 0)
            ));
        }
        let _ = write!(self.out, "<p class=\"soft\">{}</p>", esc(&parts.join(", ")));
    }

    fn target_pictures(&mut self, target: Option<&NightTarget>, picture: Option<&Bytes>) {
        let curve = target.filter(|t| t.altitude.len() > 1);
        if picture.is_none() && curve.is_none() {
            return;
        }
        let both = picture.is_some() && curve.is_some();
        let _ = write!(
            self.out,
            "<div class=\"pair{}\">",
            if both { "" } else { " one" }
        );
        if let Some(jpeg) = picture {
            let _ = write!(
                self.out,
                "<img alt=\"{}\" src=\"data:image/jpeg;base64,{}\">",
                self.t("Sharpest frame", "Schärfstes Bild"),
                base64::engine::general_purpose::STANDARD.encode(jpeg)
            );
        }
        if let Some(target) = curve {
            self.altitude(target);
        }
        self.out.push_str("</div>");
    }

    fn altitude(&mut self, target: &NightTarget) {
        let curve = &target.altitude;
        let axis = Axis::new(curve[0].at, curve[curve.len() - 1].at, 40.0, 890.0);
        let y = |deg: f64| 330.0 - deg.clamp(0.0, 90.0) / 90.0 * 310.0;
        let label = self.t("Altitude", "Höhe");
        let _ = write!(
            self.out,
            "<svg viewBox=\"0 0 900 370\" role=\"img\" aria-label=\"{label}\">"
        );
        let (from, to) = (axis.x(target.first_at), axis.x(target.last_at));
        let _ = write!(
            self.out,
            "<rect x=\"{from:.1}\" y=\"20\" width=\"{:.1}\" height=\"310\" fill=\"var(--blue)\" opacity=\".14\"/>",
            (to - from).max(1.0)
        );
        for deg in [0.0, 30.0, 60.0, 90.0] {
            let _ = write!(
                self.out,
                "<path d=\"M40 {0:.1}H890\" stroke=\"var(--line)\"/><text x=\"34\" y=\"{1:.1}\" text-anchor=\"end\">{deg:.0}\u{b0}</text>",
                y(deg),
                y(deg) + 4.0
            );
        }
        self.hours(axis, 330.0, 336.0, 354.0);
        let line = |value: fn(&NightAltitude) -> Option<f64>| {
            let mut path = String::new();
            let mut pen = 'M';
            for point in curve {
                match value(point).filter(|deg| *deg >= 0.0) {
                    Some(deg) => {
                        let _ = write!(path, "{pen}{:.1} {:.1}", axis.x(point.at), y(deg));
                        pen = 'L';
                    }
                    None => pen = 'M',
                }
            }
            path
        };
        let moon = line(|p| p.moon_deg);
        if !moon.is_empty() {
            let _ = write!(
                self.out,
                "<path d=\"{moon}\" fill=\"none\" stroke=\"var(--soft)\" stroke-width=\"2\" stroke-dasharray=\"6 5\"><title>{}</title></path>",
                self.t("Moon", "Mond")
            );
        }
        let _ = write!(
            self.out,
            "<path d=\"{}\" fill=\"none\" stroke=\"var(--blue)\" stroke-width=\"3\"/>",
            line(|p| Some(p.target_deg))
        );
        let _ = write!(
            self.out,
            "<text x=\"46\" y=\"14\">{label}{}</text></svg>",
            if moon.is_empty() {
                String::new()
            } else {
                format!(" ({})", self.t("dashed: Moon", "gestrichelt: Mond"))
            }
        );
    }

    fn quality(&mut self, quality: &NightQuality) {
        let mut rows: Vec<(&str, NightRange, usize, &str)> = Vec::new();
        let mut add = |name, range: Option<NightRange>, digits, unit| {
            if let Some(range) = range {
                rows.push((name, range, digits, unit));
            }
        };
        add("HFR", quality.hfr_px, 2, " px");
        add("FWHM", quality.fwhm_px, 2, " px");
        add(
            self.t("Eccentricity", "Exzentrizität"),
            quality.eccentricity,
            2,
            "",
        );
        add(self.t("Stars", "Sterne"), quality.stars, 0, "");
        add(
            self.t("Background", "Hintergrund"),
            quality.background,
            0,
            "",
        );
        add(
            self.t("Guiding", "Nachführung"),
            quality.guiding_arcsec,
            2,
            "\u{2033}",
        );
        if rows.is_empty() {
            return;
        }
        let _ = write!(
            self.out,
            "<div class=\"scroll\"><table><tr><th>{}</th><th>Min.</th><th>{}</th><th>Max.</th><th>{}</th></tr>",
            self.t("Quality", "Qualität"),
            self.t("Median", "Median"),
            self.t("Variation", "Streuung"),
        );
        for (name, range, digits, unit) in rows {
            let _ = write!(
                self.out,
                "<tr><td>{name}</td><td>{}{unit}</td><td>{}{unit}</td><td>{}{unit}</td><td>{}</td></tr>",
                self.number(range.min, digits),
                self.number(range.median, digits),
                self.number(range.max, digits),
                self.some(range.variation.map(|v| v * 100.0), 0, " %"),
            );
        }
        self.out.push_str("</table></div>");
    }

    fn history(&mut self, target: &NightTarget) {
        if target.history.is_empty() {
            return;
        }
        let _ = write!(
            self.out,
            "<div class=\"scroll\"><table><tr><th>{}</th><th>{}</th><th>{}</th><th>HFR</th></tr>",
            self.t("Earlier nights", "Frühere Nächte"),
            self.t("Frames", "Bilder"),
            self.t("Exposure", "Belichtung"),
        );
        for night in target.history.iter().take(10) {
            let _ = write!(
                self.out,
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                self.date(night.opened_at),
                night.frames,
                duration(night.exposure_s),
                self.some(night.median_hfr_px, 2, " px")
            );
        }
        self.out.push_str("</table></div>");
    }

    fn charts(&mut self, details: &NightDetails) {
        let frames = &details.frames;
        if frames.len() < 2 {
            return;
        }
        let axis = Axis::new(frames[0].at, frames[frames.len() - 1].at, 56.0, 890.0);
        let charts: [(&str, &str, usize, FrameValue); 7] = [
            ("HFR", "px", 2, |f| f.hfr_px),
            ("FWHM", "px", 2, |f| f.fwhm_px),
            (
                self.t("Guiding error", "Nachführfehler"),
                "\u{2033}",
                2,
                |f| f.guiding_arcsec,
            ),
            (self.t("Stars", "Sterne"), "", 0, |f| f.stars.map(f64::from)),
            (self.t("Background", "Hintergrund"), "", 0, |f| f.background),
            (self.t("Temperature", "Temperatur"), "\u{b0}C", 1, |f| {
                f.temperature_c
            }),
            (self.t("Focuser position", "Fokusposition"), "", 0, |f| {
                f.focuser_position.map(f64::from)
            }),
        ];
        let mut heading = false;
        for (name, unit, digits, value) in charts {
            let points: Vec<(&NightFrame, f64)> = frames
                .iter()
                .filter_map(|f| value(f).map(|v| (f, v)))
                .collect();
            if points.len() < 2 {
                continue;
            }
            if !heading {
                heading = true;
                let _ = write!(
                    self.out,
                    "<h2>{}</h2>",
                    self.t("Over the night", "Werte im Verlauf")
                );
            }
            self.chart(name, unit, digits, &points, axis, details);
        }
    }

    fn chart(
        &mut self,
        name: &str,
        unit: &str,
        digits: usize,
        points: &[(&NightFrame, f64)],
        axis: Axis,
        details: &NightDetails,
    ) {
        let (low, high) = points
            .iter()
            .fold((f64::MAX, f64::MIN), |(low, high), (_, v)| {
                (low.min(*v), high.max(*v))
            });
        let step = grid_step((high - low).max(high.abs() * 0.02).max(0.01), 4.0);
        let bottom = (low / step).floor() * step;
        let top = ((high / step).ceil() * step).max(bottom + step);
        let y = |v: f64| 170.0 - (v - bottom) / (top - bottom) * 145.0;
        let label = if unit.is_empty() {
            name.to_owned()
        } else {
            format!("{name} ({unit})")
        };
        let _ = write!(
            self.out,
            "<div class=\"card\"><svg viewBox=\"0 0 900 205\" role=\"img\" aria-label=\"{0}\"><text x=\"56\" y=\"14\">{0}</text>",
            esc(&label)
        );
        let mut line = bottom;
        let line_digits = if step >= 1.0 { 0 } else { digits.max(1) };
        while line <= top + step * 0.01 {
            let _ = write!(
                self.out,
                "<path d=\"M56 {0:.1}H890\" stroke=\"var(--line)\"/><text x=\"50\" y=\"{1:.1}\" text-anchor=\"end\">{2}</text>",
                y(line),
                y(line) + 4.0,
                self.number(line, line_digits)
            );
            line += step;
        }
        for focus in &details.autofocus {
            let x = axis.x(focus.at);
            let _ = write!(
                self.out,
                "<path d=\"M{x:.1} 25V170\" stroke=\"{}\" stroke-dasharray=\"3 4\"><title>{} {}</title></path>",
                use_colour(NightUse::Autofocus),
                self.use_name(NightUse::Autofocus),
                self.clock(focus.at)
            );
        }
        self.hours(axis, 170.0, 176.0, 194.0);
        let mut path = String::new();
        let mut before: Option<&NightFrame> = None;
        for (frame, value) in points {
            // Filters and targets have their own level: a line across them would mislead.
            let joined =
                before.is_some_and(|b| b.target == frame.target && b.filter == frame.filter);
            let _ = write!(
                path,
                "{}{:.1} {:.1}",
                if joined { 'L' } else { 'M' },
                axis.x(frame.at),
                y(*value)
            );
            before = Some(frame);
        }
        let _ = write!(
            self.out,
            "<path d=\"{path}\" fill=\"none\" stroke=\"var(--blue)\" stroke-width=\"1.6\"/>"
        );
        for (frame, value) in points {
            let _ = write!(
                self.out,
                "<circle cx=\"{:.1}\" cy=\"{:.1}\" r=\"2.6\" fill=\"var(--blue)\"><title>{} {} {}{}</title></circle>",
                axis.x(frame.at),
                y(*value),
                self.clock(frame.at),
                esc(frame.filter.as_deref().unwrap_or_default()),
                self.number(*value, digits),
                esc(unit)
            );
        }
        self.out.push_str("</svg></div>");
    }

    /// Frames worth a look before stacking.
    fn suspects(&mut self, details: &NightDetails) {
        let suspects: Vec<&NightFrame> = details
            .frames
            .iter()
            .filter(|f| f.blurred || f.few_stars)
            .collect();
        if suspects.is_empty() {
            return;
        }
        let _ = write!(
            self.out,
            "<h2>{}</h2><p class=\"soft\">{}</p><div class=\"card scroll\"><table><tr><th>{}</th><th>{}</th><th>{}</th><th>HFR</th><th>{}</th><th>{}</th></tr>",
            self.t("Frames to check", "Bilder zum Prüfen"),
            self.t(
                "Much less sharp, or with far fewer stars, than the other frames of the same target and filter.",
                "Deutlich unschärfer oder mit viel weniger Sternen als die übrigen Bilder mit demselben Ziel und Filter.",
            ),
            self.t("Time", "Uhrzeit"),
            self.t("Target", "Ziel"),
            self.t("Filter", "Filter"),
            self.t("Stars", "Sterne"),
            self.t("Reason", "Grund"),
        );
        for frame in suspects.iter().take(60) {
            let reason = match (frame.blurred, frame.few_stars) {
                (true, true) => self.t("blurred, few stars", "unscharf, wenige Sterne"),
                (true, false) => self.t("blurred", "unscharf"),
                _ => self.t("few stars", "wenige Sterne"),
            };
            let _ = write!(
                self.out,
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{reason}</td></tr>",
                self.local(frame.at, "%H:%M:%S"),
                esc(&self.target_label(frame.target as usize)),
                esc(frame.filter.as_deref().unwrap_or("-")),
                self.some(frame.hfr_px, 2, " px"),
                frame
                    .stars
                    .map_or_else(|| "-".to_owned(), |stars| stars.to_string()),
            );
        }
        self.out.push_str("</table></div>");
        if suspects.len() > 60 {
            let _ = write!(
                self.out,
                "<p class=\"soft\">{} {}</p>",
                suspects.len() - 60,
                self.t(
                    "more frames are not listed.",
                    "weitere Bilder sind nicht aufgeführt."
                )
            );
        }
    }

    fn events(&mut self) {
        let report = self.report;
        if report.timeline.is_empty() {
            return;
        }
        let _ = write!(
            self.out,
            "<h2>{}</h2><div class=\"card\"><ul class=\"events\">",
            self.t("Events", "Ereignisse")
        );
        for event in &report.timeline {
            let _ = write!(
                self.out,
                "<li><time>{}</time>{}",
                self.local(event.at, "%H:%M:%S"),
                self.event_name(event),
            );
            let detail = event.detail();
            if !detail.is_empty() {
                let _ = write!(self.out, ": <span class=\"soft\">{}</span>", esc(detail));
            }
            self.out.push_str("</li>");
        }
        self.out.push_str("</ul></div>");
    }

    fn equipment(&mut self, details: &NightDetails) {
        if details.devices.is_empty() {
            return;
        }
        let _ = write!(self.out, "<h2>{}</h2>", self.t("Equipment", "Ausrüstung"));
        if let Some(profile) = &details.profile {
            let _ = write!(
                self.out,
                "<p class=\"soft\">{}: {}</p>",
                self.t("Profile", "Profil"),
                esc(profile)
            );
        }
        self.out.push_str("<div class=\"card names\"><table>");
        for device in &details.devices {
            let _ = write!(
                self.out,
                "<tr><td>{}</td><td>{}</td></tr>",
                esc(self.device_kind(&device.kind)),
                esc(&device.name)
            );
        }
        self.out.push_str("</table></div>");
    }

    fn device_kind<'k>(&self, kind: &'k str) -> &'k str {
        match kind {
            "camera" => self.t("Camera", "Kamera"),
            "guide-camera" => self.t("Guide camera", "Leitkamera"),
            "mount" => self.t("Mount", "Montierung"),
            "focuser" => self.t("Focuser", "Fokussierer"),
            "filter-wheel" => self.t("Filter wheel", "Filterrad"),
            "rotator" => self.t("Rotator", "Rotator"),
            "dome" => self.t("Dome", "Kuppel"),
            "guider" => self.t("Guiding", "Nachführung"),
            "flat-device" => self.t("Flat panel", "Flatfeld"),
            "safety-monitor" => self.t("Safety monitor", "Sicherheitsmonitor"),
            "switch" => self.t("Switch", "Schalter"),
            "weather" => self.t("Weather station", "Wetterstation"),
            other => other,
        }
    }
}

fn length(from: Timestamp, to: Timestamp) -> f64 {
    to.0.duration_since(from.0).as_secs_f64()
}

fn right_ascension(deg: f64) -> String {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // 0 to 86400
    let seconds = (deg.rem_euclid(360.0) * 240.0).round() as u32 % 86_400;
    format!(
        "{:02}h {:02}m {:02}s",
        seconds / 3600,
        seconds % 3600 / 60,
        seconds % 60
    )
}

fn declination(deg: f64) -> String {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // up to 324000
    let seconds = (deg.abs() * 3600.0).round() as u32;
    format!(
        "{}{:02}\u{b0} {:02}\u{2032} {:02}\u{2033}",
        if deg < 0.0 { '-' } else { '+' },
        seconds / 3600,
        seconds % 3600 / 60,
        seconds % 60
    )
}
