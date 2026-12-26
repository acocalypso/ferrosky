// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyGuider/Internal/IncidentMapping.cs

//! Maps flight recorder records to the [`crate::GuideIncidentRecorder`] DTOs. Port of `reference/pins/NINA.Equipment/Equipment/MyGuider/Internal/IncidentMapping.cs`.
//!
//! Naming conventions (PINS docs/INCIDENTS.md §3): kinds `PascalCase`, causes with a lower-case
//! first letter, end reasons and marker types lower case, `frames_omitted` `None` | `diskSpace`
//! | `budget`.

use ferrosky_guide_engine::core::PierSide;
use ferrosky_guide_engine::incidents::model::{
    Incident, IncidentCause, IncidentDiagnosis, IncidentEndReason, IncidentFrameRecord,
    IncidentFramesOmitted, IncidentKind, IncidentTags,
};
use ferrosky_guide_engine::incidents::store::{IncidentImage, IncidentImageKind};
use jiff::Timestamp;

use super::advanced::star_info;
use crate::{
    GuideIncident, GuideIncidentDiagnosis, GuideIncidentEvidence, GuideIncidentFrame,
    GuideIncidentImage, GuideIncidentMarker, GuideIncidentSummary, GuideIncidentTags,
    GuideIncidentTrigger,
};

/// C# `IncidentKind.ToString()`.
#[must_use]
pub fn kind_name(k: IncidentKind) -> String {
    format!("{k:?}")
}

/// C# `ToSummary`.
#[must_use]
pub fn to_summary(i: &Incident) -> GuideIncidentSummary {
    let mut kinds: Vec<String> = Vec::new();
    for t in &i.triggers {
        let k = kind_name(t.kind);
        if !kinds.contains(&k) {
            kinds.push(k);
        }
    }
    if kinds.is_empty() {
        kinds.push(kind_name(i.kind));
    }
    GuideIncidentSummary {
        id: i.id.clone(),
        start: i.start,
        end: i.end,
        kind: kind_name(i.kind),
        kinds,
        occurrences: i.occurrences,
        ongoing: i.ongoing(),
        end_reason: end_reason(i.end_reason),
        kept: i.kept,
        size_bytes: i.size_bytes,
        frame_count: if i.frame_count > 0 {
            i.frame_count
        } else {
            i32::try_from(i.frames.len()).unwrap_or(i32::MAX)
        },
        frames_omitted: frames_omitted(i.frames_omitted),
        note: i.note.clone(),
        cause: i.diagnosis.as_ref().map(|d| cause(d.cause)),
        tags: tags(&i.tags),
    }
}

/// C# `ToDto(Incident)`: the incident with triggers, markers, diagnosis and frames.
#[must_use]
pub fn to_dto(i: &Incident) -> GuideIncident {
    let scale = if i.tags.pixel_scale > 0.0 {
        i.tags.pixel_scale
    } else {
        1.0
    };
    GuideIncident {
        summary: to_summary(i),
        triggers: i
            .triggers
            .iter()
            .map(|t| GuideIncidentTrigger {
                time: t.time,
                kind: kind_name(t.kind),
                code: t.code.map(|c| c as i32),
                code_name: t.code.map(|c| c.name().to_owned()),
                message: t.message.clone(),
                detail: t.detail.clone(),
                frame: t.frame,
            })
            .collect(),
        markers: i
            .markers
            .iter()
            .map(|m| GuideIncidentMarker {
                time: m.time,
                frame: m.frame,
                marker_type: format!("{:?}", m.marker_type).to_lowercase(),
                text: m.text.clone(),
            })
            .collect(),
        diagnosis: i.diagnosis.as_ref().map(diagnosis),
        sensor_width: i.sensor_width,
        sensor_height: i.sensor_height,
        context_binning: i.context_binning,
        search_region_px: i.context.search_region_px,
        frames: i.frames.iter().map(|f| frame(f, scale)).collect(),
    }
}

/// C# `Started`: the summary of an incident that just started recording (the engine event
/// carries only id and kind).
#[must_use]
pub fn started(
    t: Timestamp,
    id: &str,
    kind: IncidentKind,
    tags_now: &IncidentTags,
) -> GuideIncidentSummary {
    GuideIncidentSummary {
        id: id.to_owned(),
        start: t,
        end: t,
        kind: kind_name(kind),
        kinds: vec![kind_name(kind)],
        occurrences: 1,
        end_reason: end_reason(IncidentEndReason::Recording),
        tags: tags(tags_now),
        ..GuideIncidentSummary::default()
    }
}

/// C# `ToDto(IncidentDiagnosis)`.
#[must_use]
pub fn diagnosis(d: &IncidentDiagnosis) -> GuideIncidentDiagnosis {
    GuideIncidentDiagnosis {
        cause: cause(d.cause),
        message: d.message.clone(),
        parameters: d.parameters.clone(),
        evidence: d
            .evidence
            .iter()
            .map(|e| GuideIncidentEvidence {
                code: e.code.clone(),
                message: e.message.clone(),
                parameters: e.parameters.clone(),
                frame: e.frame,
            })
            .collect(),
    }
}

/// C# `ToDto(IncidentFrameRecord, pixelScale)`.
#[must_use]
pub fn frame(f: &IncidentFrameRecord, pixel_scale: f64) -> GuideIncidentFrame {
    let m = f.mount.filter(|m| m.is_connected);
    let direction = |ms: i32, d: Option<ferrosky_guide_engine::core::GuideDirection>| {
        if ms > 0 {
            d.map_or_else(String::new, |d| format!("{d:?}"))
        } else {
            String::new()
        }
    };
    GuideIncidentFrame {
        frame: f.frame,
        timestamp: f.time,
        exposure_ms: f.exposure_ms,
        state: format!("{:?}", f.state),
        settling: f.settling,
        dithering: f.dithering,
        star_found: f.star_found,
        primary_estimated: f.primary_estimated,
        lost_status: f.lost_status.clone(),
        lock_x: f.lock.map(|p| p.x),
        lock_y: f.lock.map(|p| p.y),
        star_x: f.star.map(|p| p.x),
        star_y: f.star.map(|p| p.y),
        dx: f.dx,
        dy: f.dy,
        ra_distance_raw: f.ra_distance_raw,
        dec_distance_raw: f.dec_distance_raw,
        ra_arcsec: f.ra_distance_raw.map(|v| v * pixel_scale),
        dec_arcsec: f.dec_distance_raw.map(|v| v * pixel_scale),
        total_arcsec: f
            .ra_distance_raw
            .zip(f.dec_distance_raw)
            .map(|(ra, dec)| (ra * ra + dec * dec).sqrt() * pixel_scale),
        ra_duration: f.ra_duration_ms,
        ra_direction: direction(f.ra_duration_ms, f.ra_direction),
        dec_duration: f.dec_duration_ms,
        dec_direction: direction(f.dec_duration_ms, f.dec_direction),
        ra_limited: f.ra_limited,
        dec_limited: f.dec_limited,
        snr: f.snr,
        star_mass: f.star_mass,
        hfd: f.hfd,
        stars: f.stars.iter().map(star_info).collect(),
        mount_tracking: m.map(|m| m.is_tracking),
        mount_slewing: m.map(|m| m.is_slewing),
        mount_parked: m.map(|m| m.is_parked),
        pier_side: m
            .filter(|m| m.pier_side != PierSide::Unknown)
            .map(|m| format!("{:?}", m.pier_side)),
        right_ascension_hours: m.and_then(|m| m.right_ascension_hours),
        declination_deg: m.and_then(|m| m.declination_deg),
        calibration_direction: f.calibration_direction.clone(),
        calibration_step: f.calibration_step,
        has_context: f.has_context,
        has_key: f.has_key,
        crops: f.crops,
    }
}

/// C# `ToDto(IncidentImage)`.
#[must_use]
pub fn image(img: &IncidentImage) -> GuideIncidentImage {
    let crop = img.kind == IncidentImageKind::Crop;
    GuideIncidentImage {
        frame: img.frame,
        kind: format!("{:?}", img.kind).to_lowercase(),
        star: if crop { img.star } else { 0 },
        x0: if crop { img.x0 } else { 0 },
        y0: if crop { img.y0 } else { 0 },
        width: img.width,
        height: img.height,
        binning: img.binning,
        bit_depth: 16,
        pixels: img.pixels.clone(),
    }
}

/// C# `ToDto(IncidentTags)`.
#[must_use]
pub fn tags(t: &IncidentTags) -> GuideIncidentTags {
    GuideIncidentTags {
        profile_id: t.profile_id.clone(),
        profile_name: t.profile_name.clone(),
        guide_camera: t.guide_camera.clone(),
        mount: t.mount.clone(),
        simulator: t.simulator,
        pixel_scale: t.pixel_scale,
        imaging_scale: t.imaging_scale,
    }
}

/// C# `ImageKind`: `context` or `key` (case-insensitive); `None` for anything else.
#[must_use]
pub fn image_kind(kind: Option<&str>) -> Option<IncidentImageKind> {
    match kind?.trim().to_lowercase().as_str() {
        "context" => Some(IncidentImageKind::Context),
        "key" => Some(IncidentImageKind::Key),
        _ => None,
    }
}

/// C# `Cause`: the cause name with a lower-case first letter.
#[must_use]
pub fn cause(c: IncidentCause) -> String {
    let s = format!("{c:?}");
    let mut chars = s.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_lowercase().chain(chars).collect()
    })
}

/// C# `EndReason`: lower case.
#[must_use]
pub fn end_reason(r: IncidentEndReason) -> String {
    format!("{r:?}").to_lowercase()
}

/// C# `FramesOmitted`.
#[must_use]
pub fn frames_omitted(o: IncidentFramesOmitted) -> Option<String> {
    match o {
        IncidentFramesOmitted::DiskSpace => Some("diskSpace".to_owned()),
        IncidentFramesOmitted::Budget => Some("budget".to_owned()),
        IncidentFramesOmitted::None => None,
    }
}

#[cfg(test)]
pub(crate) mod samples {
    // Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Test/Equipment/MyGuider/Internal/IncidentPluginTests.cs
    //! `IncidentSamples` of the C# tests.
    #![allow(
        clippy::too_many_arguments,
        clippy::too_many_lines,
        reason = "the C# sample records, field by field"
    )]

    use ferrosky_guide_engine::core::hardware::MountSnapshot;
    use ferrosky_guide_engine::core::{GuideDirection, GuidePoint, PierSide};
    use ferrosky_guide_engine::guiding::GuideErrorCode;
    use ferrosky_guide_engine::guiding::GuiderState;
    use ferrosky_guide_engine::guiding::events::StarInfo;
    use ferrosky_guide_engine::incidents::model::{
        Incident, IncidentContext, IncidentEndReason, IncidentFrameRecord, IncidentKind,
        IncidentMarker, IncidentMarkerType, IncidentTags, IncidentTrigger,
    };
    use ferrosky_guide_engine::incidents::store::{IncidentImage, IncidentImageKind};
    use jiff::{SignedDuration, Timestamp};

    pub(crate) fn t0() -> Timestamp {
        "2026-09-26T02:13:45Z".parse().unwrap()
    }

    fn at(s: f64) -> Timestamp {
        t0() + SignedDuration::from_secs_f64(s)
    }

    fn star(
        x: f64,
        y: f64,
        snr: f64,
        mass: f64,
        hfd: f64,
        primary: bool,
        used: bool,
        weight: f64,
        reject: Option<&str>,
    ) -> StarInfo {
        StarInfo {
            x,
            y,
            snr,
            mass,
            hfd,
            is_primary: primary,
            used,
            weight,
            reject_reason: reject.map(str::to_owned),
        }
    }

    pub(crate) fn incident(id: &str) -> Incident {
        Incident {
            id: id.to_owned(),
            start: t0(),
            end: at(4.0),
            kind: IncidentKind::StarLost,
            triggers: vec![
                IncidentTrigger {
                    time: at(2.0),
                    kind: IncidentKind::StarLost,
                    code: Some(GuideErrorCode::StarLost),
                    message: "Guide star lost".into(),
                    detail: Some("LowSnr".into()),
                    frame: Some(11),
                },
                IncidentTrigger {
                    time: at(3.0),
                    kind: IncidentKind::Spike,
                    code: None,
                    message: "Spike: 3″".into(),
                    detail: None,
                    frame: Some(12),
                },
            ],
            markers: vec![
                IncidentMarker {
                    time: at(2.0),
                    frame: Some(11),
                    marker_type: IncidentMarkerType::Trigger,
                    text: Some("Guide star lost".into()),
                },
                IncidentMarker {
                    time: at(2.5),
                    frame: Some(12),
                    marker_type: IncidentMarkerType::Gap,
                    text: Some("frames 12-12: telemetry only".into()),
                },
                IncidentMarker {
                    time: at(3.0),
                    frame: Some(12),
                    marker_type: IncidentMarkerType::Recovered,
                    text: Some("Recovered".into()),
                },
                IncidentMarker {
                    time: at(4.0),
                    frame: Some(12),
                    marker_type: IncidentMarkerType::End,
                    text: Some("Recovered".into()),
                },
            ],
            end_reason: IncidentEndReason::Recovered,
            tags: IncidentTags {
                profile_id: Some("p".into()),
                profile_name: Some("Rig A".into()),
                guide_camera: Some("ASI".into()),
                mount: Some("EQ6".into()),
                simulator: false,
                pixel_scale: 2.0,
                imaging_scale: Some(1.1),
            },
            context: IncidentContext {
                search_region_px: 17,
                ..IncidentContext::default()
            },
            sensor_width: 1936,
            sensor_height: 1216,
            context_binning: 4,
            settings_json: Some("{\"exposureMs\":2000}".into()),
            frame_count: 2,
            frames: vec![
                IncidentFrameRecord {
                    frame: 11,
                    time: at(2.0),
                    exposure_ms: 2000.0,
                    state: GuiderState::Guiding,
                    star_found: true,
                    lock: Some(GuidePoint::new(100.0, 50.0)),
                    star: Some(GuidePoint::new(100.3, 49.6)),
                    ra_distance_raw: Some(0.3),
                    dec_distance_raw: Some(-0.4),
                    ra_duration_ms: 120,
                    ra_direction: Some(GuideDirection::West),
                    dec_duration_ms: 0,
                    dec_direction: Some(GuideDirection::North),
                    snr: Some(30.0),
                    stars: vec![
                        star(100.3, 49.6, 30.0, 9000.0, 2.2, true, true, 1.0, None),
                        star(
                            20.0,
                            30.0,
                            10.0,
                            3000.0,
                            2.1,
                            false,
                            false,
                            0.0,
                            Some("Miss"),
                        ),
                    ],
                    mount: Some(MountSnapshot {
                        is_connected: true,
                        pier_side: PierSide::West,
                        declination_deg: Some(20.0),
                        right_ascension_hours: Some(5.0),
                        ..MountSnapshot::default()
                    }),
                    has_context: true,
                    crops: 2,
                    ..IncidentFrameRecord::default()
                },
                IncidentFrameRecord {
                    frame: 12,
                    time: at(4.0),
                    exposure_ms: 2000.0,
                    state: GuiderState::Calibrating,
                    star_found: false,
                    lost_status: Some("LowSnr".into()),
                    mount: Some(MountSnapshot::default()),
                    calibration_direction: Some("West".into()),
                    calibration_step: Some(3),
                    ..IncidentFrameRecord::default()
                },
            ],
            ..Incident::default()
        }
    }

    fn img(
        frame: i64,
        kind: IncidentImageKind,
        star: i32,
        x0: i32,
        y0: i32,
        w: i32,
        h: i32,
        binning: i32,
        pixels: Vec<u16>,
    ) -> IncidentImage {
        IncidentImage {
            frame,
            kind,
            star,
            x0,
            y0,
            width: w,
            height: h,
            binning,
            pixels,
            ..IncidentImage::default()
        }
    }

    pub(crate) fn images() -> Vec<IncidentImage> {
        vec![
            img(
                11,
                IncidentImageKind::Context,
                0,
                0,
                0,
                4,
                2,
                4,
                vec![1, 2, 3, 4, 5, 6, 7, 8],
            ),
            img(
                11,
                IncidentImageKind::Key,
                0,
                0,
                0,
                2,
                2,
                1,
                vec![9, 9, 9, 9],
            ),
            img(11, IncidentImageKind::Crop, 0, 85, 35, 2, 1, 1, vec![5, 6]),
            img(11, IncidentImageKind::Crop, 1, 5, 15, 2, 1, 1, vec![7, 8]),
        ]
    }
}

#[cfg(test)]
mod tests {
    // Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Test/Equipment/MyGuider/Internal/IncidentPluginTests.cs
    use ferrosky_guide_engine::core::param_value::{ParamMap, ParamValue};
    use ferrosky_guide_engine::incidents::model::IncidentEvidence;

    use super::samples;
    use super::*;

    fn params(k: &str, v: f64) -> ParamMap {
        let mut p = ParamMap::new();
        p.insert(k.into(), v.into());
        p
    }

    #[test]
    fn summary_follows_the_naming_conventions() {
        let i = Incident {
            frames_omitted: IncidentFramesOmitted::DiskSpace,
            diagnosis: Some(IncidentDiagnosis {
                cause: IncidentCause::FieldJump,
                message: "Likely a field jump".into(),
                parameters: params("jumpPx", 4.5),
                evidence: Vec::new(),
            }),
            occurrences: 2,
            kept: true,
            ..samples::incident("20260926-021345-StarLost")
        };
        let s = to_summary(&i);
        assert_eq!(s.id, "20260926-021345-StarLost");
        assert_eq!(s.kind, "StarLost");
        assert_eq!(s.kinds, ["StarLost", "Spike"]);
        assert_eq!(s.end_reason, "recovered");
        assert_eq!(s.frames_omitted.as_deref(), Some("diskSpace"));
        assert_eq!(s.cause.as_deref(), Some("fieldJump"));
        assert_eq!(s.occurrences, 2);
        assert!(s.ongoing);
        assert!(s.kept);
        assert_eq!(s.frame_count, 2);
        assert_eq!(
            s.tags,
            GuideIncidentTags {
                profile_id: Some("p".into()),
                profile_name: Some("Rig A".into()),
                guide_camera: Some("ASI".into()),
                mount: Some("EQ6".into()),
                simulator: false,
                pixel_scale: 2.0,
                imaging_scale: Some(1.1),
            }
        );

        let plain = to_summary(&Incident {
            frames_omitted: IncidentFramesOmitted::None,
            diagnosis: None,
            frames: Vec::new(),
            frame_count: 7,
            ..i
        });
        assert_eq!(plain.frames_omitted, None);
        assert_eq!(plain.cause, None);
        assert_eq!(plain.frame_count, 7);
        assert_eq!(
            frames_omitted(IncidentFramesOmitted::Budget).as_deref(),
            Some("budget")
        );
        assert_eq!(end_reason(IncidentEndReason::Cap), "cap");
        let causes: Vec<String> = [
            IncidentCause::Clouds,
            IncidentCause::Dew,
            IncidentCause::GuideStarOnly,
            IncidentCause::DriftTooFast,
            IncidentCause::MountNotMoving,
            IncidentCause::CalibrationMismatch,
            IncidentCause::MountMoved,
            IncidentCause::Camera,
            IncidentCause::PeriodicSpike,
            IncidentCause::Unclear,
        ]
        .into_iter()
        .map(cause)
        .collect();
        assert_eq!(
            causes,
            [
                "clouds",
                "dew",
                "guideStarOnly",
                "driftTooFast",
                "mountNotMoving",
                "calibrationMismatch",
                "mountMoved",
                "camera",
                "periodicSpike",
                "unclear"
            ]
        );
    }

    #[test]
    fn incident_maps_triggers_markers_diagnosis_and_frames() {
        let i = Incident {
            diagnosis: Some(IncidentDiagnosis {
                cause: IncidentCause::Clouds,
                message: "Likely clouds".into(),
                parameters: params("dropPercent", 80.0),
                evidence: vec![IncidentEvidence {
                    code: "starsFaded".into(),
                    message: "3 stars faded".into(),
                    parameters: {
                        let mut p = params("stars", 3.0);
                        p.insert("seconds".into(), 12.0.into());
                        p
                    },
                    frame: Some(11),
                }],
            }),
            ..samples::incident("x")
        };
        let d = to_dto(&i);
        assert_eq!(d.search_region_px, 17);
        assert_eq!(d.sensor_width, 1936);
        assert_eq!(d.context_binning, 4);
        assert_eq!(
            d.triggers[0],
            GuideIncidentTrigger {
                time: i.triggers[0].time,
                kind: "StarLost".into(),
                code: Some(100),
                code_name: Some("StarLost".into()),
                message: "Guide star lost".into(),
                detail: Some("LowSnr".into()),
                frame: Some(11),
            }
        );
        assert_eq!(d.triggers[1].code, None);
        assert_eq!(d.triggers[1].code_name, None);
        assert_eq!(
            d.markers
                .iter()
                .map(|m| m.marker_type.as_str())
                .collect::<Vec<_>>(),
            ["trigger", "gap", "recovered", "end"]
        );
        let diag = d.diagnosis.as_ref().unwrap();
        assert_eq!(diag.cause, "clouds");
        assert_eq!(diag.parameters["dropPercent"], ParamValue::Double(80.0));
        assert_eq!(diag.evidence.len(), 1);
        assert_eq!(diag.evidence[0].code, "starsFaded");
        assert_eq!(diag.evidence[0].frame, Some(11));
        assert_eq!(
            diag.evidence[0].parameters["stars"],
            ParamValue::Double(3.0)
        );

        let found = &d.frames[0];
        assert_eq!(found.state, "Guiding");
        assert!(
            (found.ra_arcsec.unwrap() - 0.6).abs() < 1e-9,
            "raw px × the guide pixel scale"
        );
        assert!((found.dec_arcsec.unwrap() + 0.8).abs() < 1e-9);
        assert!((found.total_arcsec.unwrap() - 1.0).abs() < 1e-9);
        assert_eq!(found.ra_direction, "West");
        assert_eq!(found.dec_direction, "");
        assert_eq!(found.lock_x, Some(100.0));
        assert_eq!(found.star_x, Some(100.3));
        assert_eq!(found.mount_tracking, Some(true));
        assert_eq!(found.pier_side.as_deref(), Some("West"));
        assert_eq!(found.declination_deg, Some(20.0));
        assert_eq!(found.stars.len(), 2);
        assert_eq!(found.stars[1].reject_reason.as_deref(), Some("Miss"));
        assert!(found.has_context);
        assert_eq!(found.crops, 2);

        let lost = &d.frames[1];
        assert!(!lost.star_found);
        assert_eq!(lost.lost_status.as_deref(), Some("LowSnr"));
        assert_eq!(lost.star_x, None);
        assert_eq!(lost.total_arcsec, None);
        assert_eq!(lost.mount_tracking, None, "the mount was not connected");
        assert_eq!(lost.pier_side, None);
        assert_eq!(lost.calibration_direction.as_deref(), Some("West"));
        assert_eq!(lost.calibration_step, Some(3));
    }

    #[test]
    fn images_carry_their_geometry_and_16_bit_pixels() {
        let key = image(&IncidentImage {
            frame: 5,
            kind: IncidentImageKind::Key,
            width: 3,
            height: 2,
            x0: 9,
            y0: 9,
            pixels: vec![1, 2, 3, 4, 5, 6],
            ..IncidentImage::default()
        });
        assert_eq!(
            key,
            GuideIncidentImage {
                frame: 5,
                kind: "key".into(),
                star: 0,
                x0: 0,
                y0: 0,
                width: 3,
                height: 2,
                binning: 1,
                bit_depth: 16,
                pixels: vec![1, 2, 3, 4, 5, 6],
            }
        );
        let crop = image(&IncidentImage {
            frame: 5,
            kind: IncidentImageKind::Crop,
            star: 2,
            width: 1,
            height: 1,
            x0: 40,
            y0: 12,
            pixels: vec![7],
            ..IncidentImage::default()
        });
        assert_eq!(
            (crop.kind.as_str(), crop.star, crop.x0, crop.y0),
            ("crop", 2, 40, 12)
        );
        let context = image(&IncidentImage {
            kind: IncidentImageKind::Context,
            width: 1,
            height: 1,
            binning: 4,
            pixels: vec![1],
            ..IncidentImage::default()
        });
        assert_eq!((context.kind.as_str(), context.binning), ("context", 4));
        assert_eq!(
            image_kind(Some("Context")),
            Some(IncidentImageKind::Context)
        );
        assert_eq!(image_kind(Some("key")), Some(IncidentImageKind::Key));
        assert_eq!(image_kind(Some("crop")), None);
        assert_eq!(image_kind(None), None);
    }

    #[test]
    fn started_summary_is_recording() {
        let s = started(
            samples::t0(),
            "20260926-021345-Manual",
            IncidentKind::Manual,
            &IncidentTags {
                simulator: true,
                ..IncidentTags::default()
            },
        );
        assert_eq!(s.id, "20260926-021345-Manual");
        assert_eq!(s.kind, "Manual");
        assert_eq!(s.end_reason, "recording");
        assert!(s.tags.simulator);
    }
}
