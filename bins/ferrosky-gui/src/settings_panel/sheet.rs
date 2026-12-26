// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Which profile settings belong together. A device page and a settings page each show one
//! [`Sheet`]: the settings most people need, then the rest behind one disclosure.

use super::catalogue::{CHOICES, ROWS};
use ferrosky_proto::DeviceKindDto as Kind;
use serde_json::Value;

/// The name of a setting.
pub(super) struct Row {
    /// JSON pointer into the profile.
    pub(super) pointer: &'static str,
    /// Message id of the name.
    pub(super) name: &'static str,
    /// The unit: a sign such as "mm", or the message id of a word.
    pub(super) unit: Option<&'static str>,
    /// Message id of the explanation below the name.
    pub(super) help: Option<&'static str>,
}

/// One option of a setting with a fixed list.
pub(super) struct Choice {
    /// JSON pointer into the profile.
    pub(super) pointer: &'static str,
    /// The stored value.
    pub(super) value: &'static str,
    /// Message id of the name.
    pub(super) name: &'static str,
}

/// Settings under one heading.
pub(crate) struct Section {
    /// Message id of the heading.
    pub(super) title: Option<&'static str>,
    /// JSON pointers in display order.
    pub(super) rows: &'static [&'static str],
}

/// The settings of one page.
pub(crate) struct Sheet {
    /// Always visible.
    pub(super) main: &'static [Section],
    /// Behind "More settings".
    pub(super) more: &'static [Section],
}

const fn plain(rows: &'static [&'static str]) -> Section {
    Section { title: None, rows }
}

const fn titled(title: &'static str, rows: &'static [&'static str]) -> Section {
    Section {
        title: Some(title),
        rows,
    }
}

const CAMERA: Sheet = Sheet {
    main: &[plain(&[
        "/camera/gain",
        "/camera/offset",
        "/camera/binning",
    ])],
    more: &[plain(&[
        "/devices/camera/autoConnect",
        "/camera/coolingTargetC",
        "/camera/coolingDurationS",
        "/camera/warmingDurationS",
        "/camera/readoutMode",
        "/camera/bayerOverride",
        "/camera/downloadTimeoutS",
    ])],
};

const GUIDE_CAMERA: Sheet = Sheet {
    main: &[plain(&[
        "/guideCamera/gain",
        "/guideCamera/offset",
        "/guideCamera/binning",
    ])],
    more: &[plain(&[
        "/devices/guideCamera/autoConnect",
        "/guideCamera/coolingTargetC",
        "/guideCamera/coolingDurationS",
        "/guideCamera/warmingDurationS",
        "/guideCamera/readoutMode",
        "/guideCamera/bayerOverride",
        "/guideCamera/downloadTimeoutS",
    ])],
};

const MOUNT: Sheet = Sheet {
    main: &[plain(&[
        "/telescope/flipEarliestMinutes",
        "/telescope/flipLatestMinutes",
        "/telescope/flipPauseMinutes",
        "/telescope/flipAutofocus",
        "/telescope/flipRotateImage",
        "/telescope/reverseRa",
        "/telescope/reverseDec",
        "/telescope/mountSiteSync",
        "/telescope/mountTimeSync",
    ])],
    more: &[plain(&[
        "/devices/mount/autoConnect",
        "/devices/mount/readOnly",
        "/telescope/pierSideReversed",
        "/telescope/azimuthKnobArcminPerTurn",
        "/telescope/azimuthKnobClockwise",
        "/telescope/altitudeKnobArcminPerTurn",
        "/telescope/altitudeKnobClockwise",
    ])],
};

const FOCUSER: Sheet = Sheet {
    main: &[plain(&[
        "/autofocus/stepSize",
        "/autofocus/samples",
        "/autofocus/backlash",
    ])],
    more: &[plain(&[
        "/devices/focuser/autoConnect",
        "/autofocus/framesPerPoint",
        "/autofocus/settleMs",
        "/autofocus/metric",
        "/autofocus/starDetection",
        "/autofocus/fit",
        "/autofocus/minRSquared",
        "/autofocus/stepPreviews",
    ])],
};

const FILTER_WHEEL: Sheet = Sheet {
    main: &[plain(&["/filters"])],
    more: &[plain(&["/devices/filterWheel/autoConnect"])],
};

const DOME: Sheet = Sheet {
    main: &[
        titled(
            "profile-dome-safety",
            &[
                "/domeSafety/closeOnUnsafe",
                "/domeSafety/requireSafetyMonitor",
                "/domeSafety/parkMountBeforeClosing",
                "/domeSafety/requireParkedMount",
                "/domeSafety/requireOpenToUnpark",
            ],
        ),
        titled(
            "profile-dome-size",
            &[
                "/dome/radiusMm",
                "/dome/mountNorthMm",
                "/dome/mountEastMm",
                "/dome/mountUpMm",
                "/dome/gemAxisMm",
            ],
        ),
    ],
    more: &[plain(&[
        "/devices/dome/autoConnect",
        "/domeSafety/parkDomeBeforeShutter",
        "/domeSafety/homeBeforeParking",
        "/dome/decOffsetMm",
        "/dome/lateralAxisMm",
        "/dome/azimuthToleranceDeg",
        "/dome/syncTimeoutS",
    ])],
};

const WEATHER: Sheet = Sheet {
    main: &[plain(&[
        "/webWeather/openWeatherMapApiKey",
        "/webWeather/weatherCompanyApiKey",
        "/webWeather/weatherUndergroundApiKey",
        "/webWeather/weatherUndergroundStation",
    ])],
    more: &[plain(&[
        "/devices/weather/autoConnect",
        "/webWeather/pollIntervalS",
    ])],
};

const GUIDER: Sheet = Sheet {
    main: &[plain(&["/devices/guider/autoConnect"])],
    more: &[],
};

const ROTATOR: Sheet = Sheet {
    main: &[plain(&[
        "/rotator/range",
        "/rotator/rangeStartDeg",
        "/devices/rotator/autoConnect",
    ])],
    more: &[],
};

const FLAT_DEVICE: Sheet = Sheet {
    main: &[plain(&["/devices/flatDevice/autoConnect"])],
    more: &[],
};

const SWITCH: Sheet = Sheet {
    main: &[plain(&["/devices/switch/autoConnect"])],
    more: &[],
};

const SAFETY_MONITOR: Sheet = Sheet {
    main: &[plain(&["/devices/safetyMonitor/autoConnect"])],
    more: &[],
};

/// The settings on the page of a device.
pub(crate) fn device(kind: Kind) -> &'static Sheet {
    match kind {
        Kind::Camera => &CAMERA,
        Kind::GuideCamera => &GUIDE_CAMERA,
        Kind::Mount => &MOUNT,
        Kind::Focuser => &FOCUSER,
        Kind::FilterWheel => &FILTER_WHEEL,
        Kind::Rotator => &ROTATOR,
        Kind::Dome => &DOME,
        Kind::FlatDevice => &FLAT_DEVICE,
        Kind::Guider => &GUIDER,
        Kind::SafetyMonitor => &SAFETY_MONITOR,
        Kind::Switch => &SWITCH,
        Kind::Weather => &WEATHER,
    }
}

/// Settings > Site.
pub(crate) const SITE: Sheet = Sheet {
    main: &[plain(&[
        "/site/name",
        "/site/latitudeDeg",
        "/site/longitudeDeg",
        "/site/elevationM",
    ])],
    more: &[
        plain(&["/site/observer", "/site/observatory", "/site/horizon"]),
        titled(
            "profile-section-gps",
            &[
                "/gnss/source",
                "/gnss/serialPort",
                "/gnss/baud",
                "/gnss/gpsdHost",
                "/gnss/gpsdPort",
            ],
        ),
    ],
};

/// Settings > Telescope.
pub(crate) const TELESCOPE: Sheet = Sheet {
    main: &[plain(&[
        "/telescope/name",
        "/telescope/focalLengthMm",
        "/telescope/apertureMm",
        "/telescope/focalRatio",
    ])],
    more: &[],
};

/// Settings > Saving images.
pub(crate) const IMAGES: Sheet = Sheet {
    main: &[
        plain(&[
            "/imaging/directory",
            "/imaging/fileFormat",
            "/imaging/fits/compression",
            "/imaging/xisf/compression",
        ]),
        titled("profile-section-names", &["/imaging/nameTemplates/light"]),
    ],
    more: &[
        titled(
            "profile-section-other-names",
            &[
                "/imaging/nameTemplates/dark",
                "/imaging/nameTemplates/flat",
                "/imaging/nameTemplates/bias",
                "/imaging/nameTemplates/snapshot",
            ],
        ),
        titled(
            "profile-section-writing",
            &[
                "/imaging/saveQueueLength",
                "/imaging/xisf/shuffle",
                "/imaging/xisf/checksum",
            ],
        ),
        titled(
            "profile-section-preview",
            &[
                "/preview/debayer",
                "/preview/stretch/linked",
                "/preview/stretch/targetMedian",
                "/preview/stretch/shadowClipMad",
            ],
        ),
    ],
};

/// Settings > Guiding.
pub(crate) const GUIDING: Sheet = Sheet {
    main: &[
        plain(&[
            "/guiding/source",
            "/guiding/internal/exposureS",
            "/guiding/internal/multiStar",
            "/guiding/phd2/host",
            "/guiding/phd2/instance",
            "/guiding/phd2/profile",
            "/guiding/phd2/autoLaunch",
            "/guiding/mgen/port",
            "/guiding/mgen/focalLengthMm",
        ]),
        titled(
            "profile-section-dither",
            &[
                "/guiding/dither/everyNExposures",
                "/guiding/dither/pixels",
                "/guiding/dither/raOnly",
            ],
        ),
    ],
    more: &[
        titled(
            "profile-section-settle",
            &[
                "/guiding/dither/settle/pixels",
                "/guiding/dither/settle/timeS",
                "/guiding/dither/settle/timeoutS",
                "/guiding/internal/ditherMode",
                "/guiding/internal/ditherScale",
                "/guiding/internal/fastRecenter",
            ],
        ),
        titled(
            "profile-section-phd2",
            &["/guiding/phd2/port", "/guiding/phd2/exePath"],
        ),
        titled("profile-section-mgen", &["/guiding/mgen/pixelMargin"]),
        titled(
            "profile-section-guide-image",
            &[
                "/guiding/internal/gain",
                "/guiding/internal/offset",
                "/guiding/internal/binning",
                "/guiding/internal/focalLengthMm",
                "/guiding/internal/pixelSizeUm",
                "/guiding/internal/noiseReduction",
                "/guiding/internal/useDarkLibrary",
                "/guiding/internal/simulatorScenario",
            ],
        ),
        titled(
            "profile-section-stars",
            &[
                "/guiding/internal/maxStars",
                "/guiding/internal/minSnr",
                "/guiding/internal/minHfdPx",
                "/guiding/internal/maxHfdPx",
                "/guiding/internal/searchRegionPx",
                "/guiding/internal/saturationAdu",
                "/guiding/internal/massChangeEnabled",
                "/guiding/internal/massChangeThreshold",
                "/guiding/internal/primaryDropoutFallback",
                "/guiding/internal/reacquireTimeoutS",
            ],
        ),
        titled(
            "profile-section-calibration",
            &[
                "/guiding/internal/reuseCalibration",
                "/guiding/internal/calibrationStepMs",
                "/guiding/internal/assumeOrthogonal",
                "/guiding/internal/decCompensation",
                "/guiding/internal/decFlipRequired",
                "/guiding/internal/verifyDecAfterFlip",
                "/guiding/internal/rotatorTurnsGuideCamera",
            ],
        ),
        titled(
            "profile-section-ra",
            &[
                "/guiding/internal/ra/algorithm",
                "/guiding/internal/ra/aggression",
                "/guiding/internal/ra/minMovePx",
                "/guiding/internal/ra/hysteresis",
                "/guiding/internal/ra/lowpass2AggressivenessPct",
                "/guiding/internal/ra/correctionPace",
                "/guiding/internal/periodicErrorPrediction",
                "/guiding/internal/wormPeriodUnit",
                "/guiding/internal/wormTeeth",
                "/guiding/internal/wormPeriodS",
            ],
        ),
        titled(
            "profile-section-dec",
            &[
                "/guiding/internal/decGuideMode",
                "/guiding/internal/dec/algorithm",
                "/guiding/internal/dec/aggression",
                "/guiding/internal/dec/minMovePx",
                "/guiding/internal/dec/hysteresis",
                "/guiding/internal/dec/lowpass2AggressivenessPct",
                "/guiding/internal/dec/correctionPace",
                "/guiding/internal/dec/fastSwitch",
                "/guiding/internal/backlashCompensation",
                "/guiding/internal/backlashModel",
                "/guiding/internal/backlashPulseMs",
                "/guiding/internal/backlashRemeasureAfterSlewDeg",
            ],
        ),
        titled(
            "profile-section-pulses",
            &[
                "/guiding/internal/pulseOutput",
                "/guiding/internal/simultaneousPulses",
                "/guiding/internal/minPulseMs",
                "/guiding/internal/maxRaDurationMs",
                "/guiding/internal/maxDecDurationMs",
                "/guiding/internal/maxPulseDutyPercent",
                "/guiding/internal/pulseModel",
            ],
        ),
        titled(
            "profile-section-behaviour",
            &[
                "/guiding/internal/pauseWhenSlewing",
                "/guiding/internal/pauseWhenTrackingOff",
                "/guiding/internal/liveHints",
                "/guiding/internal/saveGuideLog",
                "/guiding/internal/incidentRecorder",
                "/guiding/internal/incidentBudgetMb",
            ],
        ),
    ],
};

/// Settings > Night planning.
pub(crate) const PLANNING: Sheet = Sheet {
    main: &[
        plain(&["/scheduler/parkOnWait", "/scheduler/idleWaitMaxS"]),
        titled(
            "profile-section-durations",
            &[
                "/scheduler/overheads/targetChangeS",
                "/scheduler/overheads/filterChangeS",
                "/scheduler/overheads/autofocusS",
                "/scheduler/overheads/ditherS",
                "/scheduler/overheads/flipS",
            ],
        ),
    ],
    more: &[
        titled(
            "profile-section-weights",
            &[
                "/scheduler/weights/priority",
                "/scheduler/weights/percentComplete",
                "/scheduler/weights/settingSoonest",
                "/scheduler/weights/meridianWindow",
                "/scheduler/weights/moonTolerance",
                "/scheduler/weights/stickiness",
            ],
        ),
        plain(&[
            "/scheduler/exposureThrottlePercent",
            "/scheduler/retainChildren",
            "/scheduler/defaultProject",
        ]),
    ],
};

/// Settings > Planetarium.
pub(crate) const PLANETARIUM: Sheet = Sheet {
    main: &[plain(&[
        "/planetarium/preferred",
        "/planetarium/stellarium/host",
        "/planetarium/stellarium/port",
        "/planetarium/cartesDuCiel/host",
        "/planetarium/cartesDuCiel/port",
        "/planetarium/theSkyX/host",
        "/planetarium/theSkyX/port",
        "/planetarium/theSkyXUseSelectedObject",
        "/planetarium/hnsky/host",
        "/planetarium/hnsky/port",
        "/planetarium/c2a/host",
        "/planetarium/c2a/port",
    ])],
    more: &[],
};

/// Settings > Safety: safety monitors and weather stations combined to one device.
pub(crate) const COMBINED: Sheet = Sheet {
    main: &[],
    more: &[plain(&["/hubs"])],
};

/// Settings > Help: how much Ferrosky logs.
pub(crate) const LOGGING: Sheet = Sheet {
    main: &[],
    more: &[plain(&["/app/logLevel", "/app/pollingIntervalS"])],
};

/// The pointer whose name and options `pointer` shares.
fn shared(pointer: &str) -> Option<String> {
    let parts: Vec<&str> = pointer.split('/').skip(1).collect();
    Some(match parts.as_slice() {
        ["guideCamera", field] => format!("/camera/{field}"),
        ["devices", _, field] => format!("/devices/{field}"),
        ["guiding", "internal", "ra" | "dec", field] => format!("/guiding/internal/axis/{field}"),
        ["planetarium", _, field] => format!("/planetarium/program/{field}"),
        _ => return None,
    })
}

/// The name, unit and explanation of a setting.
pub(super) fn row(pointer: &str) -> Option<&'static Row> {
    let find = |pointer: &str| ROWS.iter().find(|row| row.pointer == pointer);
    find(pointer).or_else(|| find(&shared(pointer)?))
}

/// The named options of a setting.
pub(super) fn choices(pointer: &str) -> Vec<&'static Choice> {
    let find = |pointer: &str| {
        CHOICES
            .iter()
            .filter(|choice| choice.pointer == pointer)
            .collect::<Vec<_>>()
    };
    let own = find(pointer);
    if own.is_empty() {
        shared(pointer).map_or(own, |pointer| find(&pointer))
    } else {
        own
    }
}

/// Whether a setting has any effect with the other settings of `profile`.
pub(super) fn applies(pointer: &str, profile: &Value) -> bool {
    let text = |at: &str| profile.pointer(at).and_then(Value::as_str).unwrap_or("");
    let on = |at: &str| profile.pointer(at).and_then(Value::as_bool) == Some(true);
    let parts: Vec<&str> = pointer.split('/').skip(1).collect();
    match parts.as_slice() {
        ["gnss", "serialPort" | "baud"] => text("/gnss/source") == "nmeaSerial",
        ["gnss", "gpsdHost" | "gpsdPort"] => text("/gnss/source") == "gpsd",
        ["imaging", "fits", _] => text("/imaging/fileFormat") == "fits",
        ["imaging", "xisf", field] => {
            text("/imaging/fileFormat") == "xisf"
                && (*field != "shuffle" || text("/imaging/xisf/compression") != "none")
        }
        ["dome", field] => {
            *field == "radiusMm" || profile.get("dome").is_some_and(Value::is_object)
        }
        ["guiding", "phd2", _] => text("/guiding/source") == "phd2",
        ["guiding", "mgen", "focalLengthMm"] => {
            matches!(text("/guiding/source"), "mgen2" | "mgen3")
        }
        ["guiding", "mgen", _] => text("/guiding/source") == "mgen2",
        ["guiding", "internal", "simulatorScenario"] => text("/guiding/source") == "simulator",
        ["guiding", "internal", rest @ ..] => {
            matches!(text("/guiding/source"), "internal" | "simulator")
                && match rest {
                    [axis @ ("ra" | "dec"), field] => {
                        let algorithm = text(&format!("/guiding/internal/{axis}/algorithm"));
                        match *field {
                            "hysteresis" => algorithm == "hysteresis",
                            "lowpass2AggressivenessPct" => algorithm == "lowpass2",
                            "correctionPace" => algorithm == "predictive",
                            "fastSwitch" => algorithm == "resistSwitch",
                            "aggression" => !matches!(algorithm, "none" | "lowpass2"),
                            _ => true,
                        }
                    }
                    ["maxStars" | "primaryDropoutFallback"] => on("/guiding/internal/multiStar"),
                    ["massChangeThreshold"] => on("/guiding/internal/massChangeEnabled"),
                    ["backlashModel" | "backlashPulseMs"] => {
                        on("/guiding/internal/backlashCompensation")
                    }
                    ["backlashRemeasureAfterSlewDeg"] => {
                        on("/guiding/internal/backlashCompensation")
                            && text("/guiding/internal/backlashModel") == "playModel"
                    }
                    ["wormPeriodUnit"] => on("/guiding/internal/periodicErrorPrediction"),
                    ["wormTeeth"] => {
                        on("/guiding/internal/periodicErrorPrediction")
                            && text("/guiding/internal/wormPeriodUnit") != "seconds"
                    }
                    ["wormPeriodS"] => {
                        on("/guiding/internal/periodicErrorPrediction")
                            && text("/guiding/internal/wormPeriodUnit") == "seconds"
                    }
                    ["incidentBudgetMb"] => on("/guiding/internal/incidentRecorder"),
                    _ => true,
                }
        }
        // The program that is asked for the target is the only one that needs an address.
        ["planetarium", program, _] => text("/planetarium/preferred") == *program,
        ["planetarium", "theSkyXUseSelectedObject"] => text("/planetarium/preferred") == "theSkyX",
        _ => true,
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn all() -> Vec<&'static Sheet> {
        let mut sheets: Vec<&Sheet> = Kind::ALL.into_iter().map(device).collect();
        sheets.extend([
            &SITE,
            &TELESCOPE,
            &IMAGES,
            &GUIDING,
            &PLANNING,
            &PLANETARIUM,
            &COMBINED,
            &LOGGING,
        ]);
        sheets
    }

    /// Every setting shown on some page.
    pub(crate) fn shown() -> Vec<&'static str> {
        all()
            .into_iter()
            .flat_map(|sheet| sheet.main.iter().chain(sheet.more))
            .flat_map(|section| section.rows)
            .copied()
            .collect()
    }

    #[test]
    fn every_setting_has_one_page_and_a_name() {
        let shown = shown();
        let unique: BTreeSet<_> = shown.iter().collect();
        assert_eq!(unique.len(), shown.len(), "a setting is on two pages");
        for pointer in &shown {
            assert!(row(pointer).is_some(), "{pointer} has no name");
        }
        for row in ROWS {
            assert!(
                shown.iter().any(|pointer| *pointer == row.pointer
                    || shared(pointer).as_deref() == Some(row.pointer)),
                "{} is on no page",
                row.pointer
            );
        }
    }

    #[test]
    fn settings_without_effect_stay_hidden() {
        let profile = serde_json::json!({
            "imaging": {"fileFormat": "fits"},
            "guiding": {"source": "phd2", "internal": {"ra": {"algorithm": "hysteresis"}}},
        });
        assert!(applies("/imaging/fits/compression", &profile));
        assert!(!applies("/imaging/xisf/compression", &profile));
        assert!(applies("/guiding/phd2/host", &profile));
        assert!(!applies("/guiding/internal/ra/hysteresis", &profile));
        assert!(applies("/dome/radiusMm", &profile));
        assert!(!applies("/dome/mountUpMm", &profile));
    }
}
