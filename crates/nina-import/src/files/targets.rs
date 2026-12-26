// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/Model/CaptureSequenceList.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA/ViewModel/Sequencer/SimpleSequence/SimpleSequenceVM.cs

//! Targets: the XML of the simple sequencer (one target or a target set) and CSV lists such
//! as those of Telescopius. XML also gives a sequence with the exposure plans.

use ferrosky_sequencer::build::{
    Acquisition, BuildOptions, ExposurePlan, J2000, MAX_TARGETS, PlanRow, SequenceSpec, TargetSpec,
    build_seeded,
};
use roxmltree::Node;
use serde_json::Value;

use super::xml::{child, children, flag, integer, number, text};
use super::{FileError, ImportKind, ImportLine, Parsed, Payload};

/// A target to save.
#[derive(Clone, Debug, PartialEq)]
pub struct ImportTarget {
    /// Name.
    pub name: String,
    /// J2000 right ascension, degrees.
    pub ra_deg: f64,
    /// J2000 declination, degrees.
    pub dec_deg: f64,
    /// Position angle, degrees.
    pub rotation_deg: Option<f64>,
}

/// Targets of a file.
#[derive(Debug)]
pub struct TargetImport {
    /// Targets to save.
    pub targets: Vec<ImportTarget>,
    /// The sequence of a sequencer XML file.
    pub sequence: Option<Value>,
}

fn target(
    lines: &mut Vec<ImportLine>,
    name: &str,
    ra_deg: Option<f64>,
    dec_deg: Option<f64>,
    rotation_deg: Option<f64>,
) -> Option<ImportTarget> {
    let name: String = name.trim().chars().take(200).collect();
    let ra = ra_deg.filter(|v| (0.0..=360.0).contains(v));
    let dec = dec_deg.filter(|v| (-90.0..=90.0).contains(v));
    let (Some(ra), Some(dec), false) = (ra, dec, name.is_empty()) else {
        lines.push(ImportLine::skip("target", "", "invalid").named(name));
        return None;
    };
    lines.push(ImportLine::take("target", format!("{ra:.4}, {dec:.4}")).named(name.clone()));
    Some(ImportTarget {
        name,
        ra_deg: ra.rem_euclid(360.0),
        dec_deg: dec,
        rotation_deg: rotation_deg
            .filter(|v| v.is_finite())
            .map(|v| v.rem_euclid(360.0)),
    })
}

fn parsed(
    lines: Vec<ImportLine>,
    targets: Vec<ImportTarget>,
    sequence: Option<Value>,
) -> Result<Parsed, FileError> {
    if lines.is_empty() {
        return Err(FileError::UnknownFormat);
    }
    Ok(Parsed {
        kind: ImportKind::Targets,
        lines,
        payload: Payload::Targets(Box::new(TargetImport { targets, sequence })),
    })
}

/// An attribute as a number.
fn attribute(node: Node<'_, '_>, name: &str) -> Option<f64> {
    node.attribute(name)?
        .trim()
        .parse()
        .ok()
        .filter(|v: &f64| v.is_finite())
}

fn set(node: Node<'_, '_>, name: &str) -> bool {
    node.attribute(name)
        .is_some_and(|v| v.eq_ignore_ascii_case("true"))
}

/// Coordinates come as an element (RA in hours) and as attributes; old files have only the
/// attributes.
fn coordinates(node: Node<'_, '_>) -> (Option<f64>, Option<f64>) {
    if let Some(c) = child(node, "Coordinates")
        && let (Some(ra), Some(dec)) = (number(c, "RA"), number(c, "Dec"))
    {
        return (Some(ra * 15.0), Some(dec));
    }
    let part = |name| attribute(node, name).unwrap_or(0.0).abs();
    let ra = attribute(node, "RAHours")
        .map(|h| (h + part("RAMinutes") / 60.0 + part("RASeconds") / 3600.0) * 15.0);
    let negative = set(node, "NegativeDec")
        || node
            .attribute("DecDegrees")
            .is_some_and(|v| v.starts_with('-'));
    let dec = attribute(node, "DecDegrees").map(|d| {
        let value = d.abs() + part("DecMinutes") / 60.0 + part("DecSeconds") / 3600.0;
        if negative { -value } else { value }
    });
    (ra, dec)
}

/// The light exposures of one target.
fn plan(node: Node<'_, '_>, name: &str, lines: &mut Vec<ImportLine>) -> ExposurePlan {
    let mut rows = Vec::new();
    for item in children(node, "CaptureSequence").take(64) {
        if flag(item, "Enabled") == Some(false) {
            continue;
        }
        let kind = text(item, "ImageType").unwrap_or("LIGHT");
        let filter = child(item, "FilterType")
            .and_then(|f| text(f, "name"))
            .map(str::to_owned);
        let exposure = number(item, "ExposureTime").filter(|v| *v > 0.0 && *v <= 3600.0);
        let count = integer(item, "TotalExposureCount")
            .and_then(|v| u32::try_from(v).ok())
            .filter(|v| (1..=10_000).contains(v));
        let summary = format!(
            "{kind} {} x {} s {}",
            count.unwrap_or(0),
            exposure.unwrap_or(0.0),
            filter.as_deref().unwrap_or("-")
        );
        let (Some(exposure_s), Some(count), "LIGHT") = (exposure, count, kind) else {
            let reason = if kind == "LIGHT" {
                "invalid"
            } else {
                "lightsOnly"
            };
            lines.push(ImportLine::skip("exposures", summary, reason).named(name));
            continue;
        };
        let setting = |field: &str| {
            integer(item, field)
                .filter(|v| *v >= 0)
                .and_then(|v| i32::try_from(v).ok())
        };
        lines.push(ImportLine::take("exposures", summary).named(name));
        rows.push(PlanRow {
            filter: filter.filter(|f| !f.trim().is_empty()),
            exposure_s,
            count,
            gain: setting("Gain"),
            offset: setting("Offset"),
            binning: child(item, "Binning")
                .and_then(|b| integer(b, "x"))
                .and_then(|v| u32::try_from(v).ok())
                .filter(|v| (1..=16).contains(v)),
        });
    }
    ExposurePlan { rows }
}

/// N.I.N.A. sets these per target, a built sequence once: a switch that any target has is on.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // Checked ranges.
fn options(options: &mut BuildOptions, node: Node<'_, '_>) {
    let autofocus = &mut options.autofocus;
    autofocus.at_target_start |= set(node, "AutoFocusOnStart");
    autofocus.after_filter_change |= set(node, "AutoFocusOnFilterChange");
    let amount = |switch: &str, value: &str| {
        attribute(node, value).filter(|v| set(node, switch) && *v > 0.0)
    };
    if let Some(v) = amount("AutoFocusAfterSetTime", "AutoFocusSetTime") {
        autofocus.after_minutes = Some(v);
    }
    if let Some(v) = amount("AutoFocusAfterSetExposures", "AutoFocusSetExposures") {
        autofocus.after_exposures = Some(v as u32);
    }
    if let Some(v) = amount(
        "AutoFocusAfterTemperatureChange",
        "AutoFocusAfterTemperatureChangeAmount",
    ) {
        autofocus.after_temperature_change_c = Some(v);
    }
    if let Some(v) = amount("AutoFocusAfterHFRChange", "AutoFocusAfterHFRChangeAmount") {
        autofocus.after_hfr_increase_percent = Some(v);
    }
    options.start_guiding |= set(node, "StartGuiding");
    let dither = children(node, "CaptureSequence")
        .filter(|item| flag(*item, "Dither") == Some(true))
        .filter_map(|item| integer(item, "DitherAmount"))
        .find_map(|v| u32::try_from(v).ok().filter(|v| *v > 0));
    options.dither_every = options.dither_every.or(dither);
}

pub(super) fn read_xml(root: Node<'_, '_>, source: &str) -> Result<Parsed, FileError> {
    let lists: Vec<Node<'_, '_>> = if root.tag_name().name() == "CaptureSequenceList" {
        vec![root]
    } else {
        children(root, "CaptureSequenceList")
            .take(MAX_TARGETS)
            .collect()
    };
    let mut lines = Vec::new();
    let mut targets = Vec::new();
    let mut specs = Vec::new();
    let mut build_options = BuildOptions {
        // What the sequence shall do with the mount is read from the targets.
        unpark_at_start: true,
        ..BuildOptions::default()
    };
    let (mut center, mut slew) = (false, false);
    for (index, list) in lists.into_iter().enumerate() {
        let name = list
            .attribute("TargetName")
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map_or_else(|| format!("Target {}", index + 1), str::to_owned);
        let (ra, dec) = coordinates(list);
        let rotation = attribute(list, "PositionAngle");
        // A sequence without a target (all zero) still has its exposure plan.
        let saved = if ra == Some(0.0) && dec == Some(0.0) {
            None
        } else {
            target(&mut lines, &name, ra, dec, rotation)
        };
        let plan = plan(list, &name, &mut lines);
        center |= set(list, "CenterTarget");
        slew |= set(list, "SlewToTarget");
        options(&mut build_options, list);
        if list.attribute("Mode") == Some("ROTATE") {
            lines.push(ImportLine::skip("rotateFilters", "", "noEquivalent").named(&name));
        }
        if attribute(list, "Delay").is_some_and(|v| v > 0.0) {
            lines.push(ImportLine::skip("delay", "", "noEquivalent").named(&name));
        }
        if !plan.rows.is_empty() {
            specs.push(TargetSpec {
                name,
                coordinates: saved.as_ref().map(|t| J2000 {
                    ra_deg: t.ra_deg,
                    dec_deg: t.dec_deg,
                }),
                rotation_deg: rotation
                    .filter(|_| set(list, "RotateTarget"))
                    .map(|v| v.rem_euclid(360.0)),
                plan,
            });
        }
        targets.extend(saved);
    }
    build_options.acquisition = if center {
        Acquisition::Center
    } else if slew {
        Acquisition::Slew
    } else {
        Acquisition::None
    };
    if build_options.acquisition == Acquisition::None {
        for spec in &mut specs {
            spec.rotation_deg = None;
        }
    }
    let sequence = if specs.is_empty() {
        None
    } else {
        let spec = SequenceSpec {
            targets: specs,
            options: build_options,
        };
        match build_seeded(&spec, source).map(serde_json::to_value) {
            Ok(Ok(document)) => Some(document),
            Ok(Err(e)) => return Err(FileError::Unreadable(e.to_string())),
            Err(e) => {
                lines.push(ImportLine::skip("sequence", e, "invalid"));
                None
            }
        }
    };
    parsed(lines, targets, sequence)
}

/// Fields of one CSV line; quotes may hold the delimiter and doubled quotes.
fn split(line: &str, delimiter: char) -> Vec<String> {
    let mut fields = vec![String::new()];
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        let Some(last) = fields.last_mut() else { break };
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                last.push('"');
                chars.next();
            }
            '"' => quoted = !quoted,
            c if c == delimiter && !quoted => fields.push(String::new()),
            c => last.push(c),
        }
    }
    fields.iter().map(|f| f.trim().to_owned()).collect()
}

struct Columns {
    delimiter: char,
    names: Vec<String>,
}

impl Columns {
    fn new(header: &str) -> Self {
        let delimiter = if header.matches(';').count() > header.matches(',').count() {
            ';'
        } else {
            ','
        };
        Self {
            delimiter,
            names: split(header, delimiter)
                .into_iter()
                .map(|n| n.to_lowercase())
                .collect(),
        }
    }

    fn find(&self, names: &[&str]) -> Option<usize> {
        names
            .iter()
            .find_map(|name| self.names.iter().position(|n| n == name))
    }

    fn target_columns(&self) -> Option<(usize, usize, usize)> {
        Some((
            self.find(&["pane", "familiar name", "name", "target", "object"])?,
            self.find(&["ra", "right ascension", "right ascension (j2000)"])?,
            self.find(&["dec", "declination", "declination (j2000)"])?,
        ))
    }
}

pub(super) fn looks_like_csv(text: &str) -> bool {
    text.lines()
        .next()
        .is_some_and(|header| Columns::new(header).target_columns().is_some())
}

/// Sexagesimal (`00h 42m 44s`, `-41 16 09`) or a decimal number. Sexagesimal right ascension
/// is in hours, a single decimal number in degrees.
fn angle(value: &str, hours: bool) -> Option<f64> {
    let value = value.trim();
    let negative = value.starts_with(['-', '\u{2212}']);
    let parts: Vec<f64> = value
        .split(|c: char| !(c.is_ascii_digit() || c == '.'))
        .filter(|p| !p.is_empty())
        .map(|p| p.parse().ok())
        .collect::<Option<_>>()?;
    let magnitude = match parts.as_slice() {
        [degrees] => *degrees,
        [first, rest @ ..] if rest.len() <= 2 => {
            let minutes = rest.first().copied().unwrap_or(0.0);
            let seconds = rest.get(1).copied().unwrap_or(0.0);
            (first + minutes / 60.0 + seconds / 3600.0) * if hours { 15.0 } else { 1.0 }
        }
        _ => return None,
    };
    Some(if negative { -magnitude } else { magnitude })
}

pub(super) fn read_csv(source: &str) -> Result<Parsed, FileError> {
    let mut rows = source.lines().filter(|l| !l.trim().is_empty());
    let columns = Columns::new(rows.next().ok_or(FileError::UnknownFormat)?);
    let (name, ra, dec) = columns.target_columns().ok_or(FileError::UnknownFormat)?;
    let catalogue = columns.find(&["catalogue entry"]);
    let rotation = columns.find(&["position angle (east)", "position angle", "rotation", "pa"]);
    let mut lines = Vec::new();
    let mut targets = Vec::new();
    for row in rows {
        if lines.len() >= MAX_TARGETS {
            lines.push(ImportLine::skip("target", "", "tooMany"));
            break;
        }
        let fields = split(row, columns.delimiter);
        let field = |index: usize| fields.get(index).map_or("", String::as_str);
        let label = match field(name) {
            "" => catalogue.map_or("", field),
            label => label,
        };
        let position_angle = rotation.and_then(|i| field(i).parse().ok());
        targets.extend(target(
            &mut lines,
            label,
            angle(field(ra), true),
            angle(field(dec), false),
            position_angle,
        ));
    }
    parsed(lines, targets, None)
}
