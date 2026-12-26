// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Profile/Profile.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Profile/FlatDeviceSettings.cs

//! `*.profile` files: a N.I.N.A. equipment profile becomes the settings of a new Ferrosky
//! profile. Devices are only listed: their ids mean nothing to Ferrosky's drivers.

use ferrosky_autofocus::fit::FitMethod;
use ferrosky_autofocus::run::{Approach, Backlash, ExposureSettings, Metric};
use ferrosky_profile::settings::{MountSiteSync, MountTimeSync, RotatorRange};
use ferrosky_profile::{FileFormat, FilterSettings, FitsCompression, Settings};
use roxmltree::Node;
use uuid::Uuid;

use super::xml::{child, flag, integer, number, text};
use super::{ImportKind, ImportLine, Parsed, Payload, shorten};

const MAX_FILTERS: usize = 64;
const MAX_FLATS: usize = 512;

/// A trained flat exposure of the profile.
#[derive(Clone, Debug, PartialEq)]
pub struct TrainedFlat {
    /// Id of the filter in the new profile, `None` without a filter wheel.
    pub filter: Option<Uuid>,
    /// Name of that filter.
    pub filter_name: Option<String>,
    /// Binning.
    pub binning: u8,
    /// Gain, `None` for the camera's own.
    pub gain: Option<i32>,
    /// Offset, `None` for the camera's own.
    pub offset: Option<i32>,
    /// Panel brightness.
    pub brightness: u32,
    /// Exposure, seconds.
    pub exposure_s: f64,
}

/// A profile ready to be created.
#[derive(Debug)]
pub struct ProfileImport {
    /// Name in N.I.N.A.
    pub name: String,
    /// Settings of the new profile; no device is selected.
    pub settings: Settings,
    /// Image folder of the profile. Only the daemon knows whether it exists there.
    pub image_folder: Option<String>,
    /// Trained flat exposures.
    pub flats: Vec<TrainedFlat>,
}

/// Collects the preview while values are mapped.
struct Reader {
    lines: Vec<ImportLine>,
}

impl Reader {
    /// Take a value inside its limits, or say that it is not usable.
    fn ranged(&mut self, field: &str, value: Option<f64>, low: f64, high: f64) -> Option<f64> {
        let value = value?;
        if (low..=high).contains(&value) {
            self.lines.push(ImportLine::take(field, value));
            Some(value)
        } else {
            self.lines.push(ImportLine::skip(field, value, "invalid"));
            None
        }
    }

    fn take(&mut self, field: &str, value: impl ToString) {
        self.lines.push(ImportLine::take(field, value));
    }

    fn skip(&mut self, field: &str, value: impl ToString, reason: &str) {
        self.lines.push(ImportLine::skip(field, value, reason));
    }

    fn text(&mut self, field: &str, value: Option<&str>, target: &mut String) {
        if let Some(value) = value {
            *target = value.chars().take(200).collect();
            self.take(field, shorten(target));
        }
    }
}

pub(super) fn read(root: Node<'_, '_>) -> Parsed {
    let mut reader = Reader { lines: Vec::new() };
    let name =
        text(root, "Name").map_or_else(|| "N.I.N.A.".to_owned(), |n| n.chars().take(100).collect());
    reader.take("profileName", &name);
    let mut settings = Settings::default();
    // Nothing is chosen for the user, not even the simulator camera of a fresh profile.
    settings.devices.camera.device_id = None;

    site(root, &mut reader, &mut settings);
    telescope(root, &mut reader, &mut settings);
    camera(root, &mut reader, &mut settings);
    filters(root, &mut reader, &mut settings);
    focuser(root, &mut reader, &mut settings);
    rotator(root, &mut reader, &mut settings);
    guiding(root, &mut reader, &mut settings);
    let image_folder = images(root, &mut reader, &mut settings);
    solver(root, &mut reader);
    let flats = flats(root, &mut reader, &settings.filters);
    devices(root, &mut reader);

    Parsed {
        kind: ImportKind::Profile,
        lines: reader.lines,
        payload: Payload::Profile(Box::new(ProfileImport {
            name,
            settings,
            image_folder,
            flats,
        })),
    }
}

fn site(root: Node<'_, '_>, r: &mut Reader, s: &mut Settings) {
    let Some(node) = child(root, "AstrometrySettings") else {
        return;
    };
    let latitude = number(node, "Latitude");
    let longitude = number(node, "Longitude");
    // N.I.N.A. starts at 0, 0: that is not a site.
    if latitude == Some(0.0) && longitude == Some(0.0) {
        r.skip("latitude", "0, 0", "notSet");
    } else {
        if let Some(v) = r.ranged("latitude", latitude, -90.0, 90.0) {
            s.site.latitude_deg = v;
        }
        if let Some(v) = r.ranged("longitude", longitude, -180.0, 180.0) {
            s.site.longitude_deg = v;
        }
        if let Some(v) = r.ranged("elevation", number(node, "Elevation"), -500.0, 10_000.0) {
            s.site.elevation_m = v;
        }
    }
    r.text("siteName", text(node, "Site"), &mut s.site.name);
    r.text("observer", text(node, "Observer"), &mut s.site.observer);
    r.text(
        "observatory",
        text(node, "Observatory"),
        &mut s.site.observatory,
    );
    if let Some(path) = text(node, "HorizonFilePath") {
        r.skip("horizonFile", shorten(path), "importSeparately");
    }
}

fn telescope(root: Node<'_, '_>, r: &mut Reader, s: &mut Settings) {
    if let Some(node) = child(root, "TelescopeSettings") {
        let t = &mut s.telescope;
        t.name.clear();
        r.text("telescopeName", text(node, "Name"), &mut t.name);
        if let Some(v) = r.ranged("focalLength", number(node, "FocalLength"), 1.0, 50_000.0) {
            t.focal_length_mm = v;
        }
        if let Some(v) = r.ranged("focalRatio", number(node, "FocalRatio"), 0.1, 100.0) {
            t.focal_ratio = Some(v);
            t.aperture_mm = (t.focal_length_mm / v * 10.0).round() / 10.0;
        }
        if flag(node, "TimeSync") == Some(false) {
            t.mount_time_sync = MountTimeSync::Never;
            r.take("timeSync", "never");
        }
        let sync = match text(node, "TelescopeLocationSyncDirection") {
            Some("TOAPPLICATION") => Some(MountSiteSync::FromMount),
            Some("TOTELESCOPE") => Some(MountSiteSync::ToMount),
            Some("NOSYNC") => Some(MountSiteSync::Never),
            _ => None,
        };
        if let Some(sync) = sync {
            t.mount_site_sync = sync;
            r.take(
                "siteSync",
                text(node, "TelescopeLocationSyncDirection").unwrap_or_default(),
            );
        }
        if let Some(v) = number(node, "SettleTime").filter(|v| *v > 0.0) {
            r.skip("slewSettle", v, "noEquivalent");
        }
    }
    let Some(node) = child(root, "MeridianFlipSettings") else {
        return;
    };
    let t = &mut s.telescope;
    if let Some(v) = r.ranged(
        "flipEarliest",
        number(node, "MinutesAfterMeridian"),
        0.0,
        60.0,
    ) {
        t.flip_earliest_minutes = Some(v);
    }
    if let Some(v) = r.ranged(
        "flipLatest",
        number(node, "MaxMinutesAfterMeridian"),
        0.0,
        60.0,
    ) {
        t.flip_latest_minutes = Some(v.max(t.flip_earliest_minutes.unwrap_or(0.0)));
    }
    if let Some(v) = r.ranged(
        "flipPause",
        number(node, "PauseTimeBeforeMeridian"),
        0.0,
        60.0,
    ) {
        t.flip_pause_minutes = v;
    }
    if let Some(v) = flag(node, "AutoFocusAfterFlip") {
        t.flip_autofocus = v;
        r.take("flipAutofocus", v);
    }
    if let Some(v) = flag(node, "RotateImageAfterFlip") {
        t.flip_rotate_image = v;
        r.take("flipRotate", v);
    }
    if flag(node, "Recenter") == Some(true) {
        r.skip("flipRecenter", true, "inSequence");
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // Ranges are checked first.
fn camera(root: Node<'_, '_>, r: &mut Reader, s: &mut Settings) {
    let Some(node) = child(root, "CameraSettings") else {
        return;
    };
    let c = &mut s.camera;
    let setting = |field: &str| integer(node, field).map(|v| v as f64);
    if let Some(v) = setting("Gain").filter(|v| *v >= 0.0) {
        c.gain = r.ranged("gain", Some(v), 0.0, 100_000.0).map(|v| v as i32);
    }
    if let Some(v) = setting("Offset").filter(|v| *v >= 0.0) {
        c.offset = r
            .ranged("offset", Some(v), 0.0, 100_000.0)
            .map(|v| v as i32);
    }
    if let Some(v) = r.ranged("binning", setting("BinningX"), 1.0, 16.0) {
        c.binning = v as u8;
    }
    if let Some(v) = r.ranged(
        "coolingTemperature",
        number(node, "Temperature"),
        -80.0,
        40.0,
    ) {
        c.cooling_target_c = v;
    }
    // N.I.N.A. gives the ramps in minutes; 0 means at once.
    for (name, field, target) in [
        (
            "CoolingDuration",
            "coolingDuration",
            &mut c.cooling_duration_s,
        ),
        (
            "WarmingDuration",
            "warmingDuration",
            &mut c.warming_duration_s,
        ),
    ] {
        let seconds = number(node, name).filter(|v| *v > 0.0).map(|v| v * 60.0);
        if let Some(v) = r.ranged(field, seconds, 0.0, 3600.0) {
            *target = v;
        }
    }
    if let Some(v) = number(node, "PixelSize").filter(|v| *v > 0.0) {
        r.skip("pixelSize", v, "fromCamera");
    }
}

fn filters(root: Node<'_, '_>, r: &mut Reader, s: &mut Settings) {
    let Some(list) =
        child(root, "FilterWheelSettings").and_then(|n| child(n, "FilterWheelFilters"))
    else {
        return;
    };
    for node in list.children().filter(Node::is_element).take(MAX_FILTERS) {
        let Some(name) = text(node, "name").map(|n| n.chars().take(100).collect::<String>()) else {
            continue;
        };
        let slot = integer(node, "position").and_then(|v| u16::try_from(v).ok());
        let Some(slot) = slot.filter(|slot| !s.filters.iter().any(|f| f.slot == *slot)) else {
            r.lines
                .push(ImportLine::skip("filter", "", "invalid").named(name));
            continue;
        };
        let offset = integer(node, "focusOffset")
            .and_then(|v| i32::try_from(v).ok())
            .unwrap_or(0);
        let positive = |field: &str| integer(node, field).filter(|v| *v >= 0);
        let exposure = ExposureSettings {
            exposure_s: number(node, "autoFocusExposureTime")
                .filter(|v| (0.001..=3600.0).contains(v)),
            binning: child(node, "autoFocusBinning")
                .and_then(|b| integer(b, "x"))
                .and_then(|v| u32::try_from(v).ok())
                .filter(|v| (2..=16).contains(v)),
            gain: positive("autoFocusGain").and_then(|v| i32::try_from(v).ok()),
            offset: positive("autoFocusOffset").and_then(|v| i32::try_from(v).ok()),
        };
        let exposure = (exposure != ExposureSettings::default()).then_some(exposure);
        r.lines.push(
            ImportLine::take("filter", format!("{}, {offset}", slot + 1)).named(name.clone()),
        );
        s.filters.push(FilterSettings {
            id: Uuid::now_v7(),
            name,
            slot,
            focus_offset_steps: offset,
            autofocus: exposure,
        });
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // Ranges are checked first.
fn focuser(root: Node<'_, '_>, r: &mut Reader, s: &mut Settings) {
    let Some(node) = child(root, "FocuserSettings") else {
        return;
    };
    let run = &mut s.autofocus;
    let setting = |field: &str| integer(node, field).map(|v| v as f64);
    if let Some(v) = r.ranged("focuserStep", setting("AutoFocusStepSize"), 1.0, 1e9) {
        run.step_size = v as u32;
    }
    // N.I.N.A. counts the points on each side of the start position.
    let samples = setting("AutoFocusInitialOffsetSteps").map(|v| v.mul_add(2.0, 1.0));
    if let Some(v) = r.ranged("focuserSamples", samples, 5.0, 31.0) {
        run.samples = v as u8;
    }
    if let Some(v) = r.ranged(
        "focuserFrames",
        setting("AutoFocusNumberOfFramesPerPoint"),
        1.0,
        16.0,
    ) {
        run.frames_per_point = v as u8;
    }
    if let Some(v) = r.ranged("minRSquared", number(node, "RSquaredThreshold"), 0.0, 1.0) {
        run.min_r_squared = v;
    }
    if text(node, "AutoFocusMethod") == Some("CONTRASTDETECTION") {
        run.metric = Metric::Contrast;
        r.take("autofocusMethod", "contrast");
    }
    let fit = match text(node, "AutoFocusCurveFitting") {
        Some("TRENDLINES") => Some(FitMethod::TrendLines),
        Some("PARABOLIC") => Some(FitMethod::Quadratic),
        Some("TRENDPARABOLIC") => Some(FitMethod::TrendQuadratic),
        _ => None,
    };
    if let Some(fit) = fit {
        run.fit = fit;
        r.take(
            "autofocusCurve",
            text(node, "AutoFocusCurveFitting").unwrap_or_default(),
        );
    }
    let step = |field| {
        integer(node, field)
            .and_then(|v| u32::try_from(v).ok())
            .filter(|v| *v <= 1_000_000)
            .unwrap_or(0)
    };
    let (inward, outward) = (step("BacklashIn"), step("BacklashOut"));
    if inward > 0 || outward > 0 {
        run.backlash = if text(node, "BacklashCompensationModel") == Some("ABSOLUTE") {
            Backlash::Offset {
                inward_steps: inward,
                outward_steps: outward,
            }
        } else if inward >= outward {
            Backlash::Overshoot {
                steps: inward,
                approach: Approach::Outward,
            }
        } else {
            Backlash::Overshoot {
                steps: outward,
                approach: Approach::Inward,
            }
        };
        r.take("backlash", format!("{inward}, {outward}"));
    }
    // N.I.N.A. has one exposure for every filter without its own.
    if let Some(v) = r.ranged(
        "autofocusExposure",
        number(node, "AutoFocusExposureTime"),
        0.001,
        3600.0,
    ) {
        for filter in &mut s.filters {
            filter
                .autofocus
                .get_or_insert_with(ExposureSettings::default)
                .exposure_s
                .get_or_insert(v);
        }
    }
}

fn rotator(root: Node<'_, '_>, r: &mut Reader, s: &mut Settings) {
    let Some(node) = child(root, "RotatorSettings") else {
        return;
    };
    let range = match text(node, "RangeType") {
        Some("HALF") => RotatorRange::Half,
        Some("QUARTER") => RotatorRange::Quarter,
        _ => return,
    };
    s.rotator.range = range;
    r.take("rotatorRange", text(node, "RangeType").unwrap_or_default());
    s.rotator.range_start_deg = number(node, "RangeStartMechanicalPosition")
        .filter(|v| v.is_finite())
        .map_or(0.0, |v| v.rem_euclid(360.0));
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // Ranges are checked first.
fn guiding(root: Node<'_, '_>, r: &mut Reader, s: &mut Settings) {
    let Some(node) = child(root, "GuiderSettings") else {
        return;
    };
    let dither = &mut s.guiding.dither;
    if let Some(v) = r.ranged("ditherPixels", number(node, "DitherPixels"), 0.0, 100.0) {
        dither.pixels = v;
    }
    if let Some(v) = flag(node, "DitherRAOnly") {
        dither.ra_only = v;
    }
    if let Some(v) = r.ranged("settlePixels", number(node, "SettlePixels"), 0.1, 50.0) {
        dither.settle.pixels = v;
    }
    if let Some(v) = r.ranged("settleTime", number(node, "SettleTime"), 0.0, 600.0) {
        dither.settle.time_s = v;
    }
    if let Some(v) = r.ranged("settleTimeout", number(node, "SettleTimeout"), 1.0, 3600.0) {
        dither.settle.timeout_s = v;
    }
    if text(node, "GuiderName") == Some("PHD2") {
        let phd2 = &mut s.guiding.phd2;
        r.text("phd2Host", text(node, "PHD2ServerUrl"), &mut phd2.host);
        if let Some(v) = r.ranged("phd2Port", number(node, "PHD2ServerPort"), 1.0, 65_000.0) {
            phd2.port = v as u16;
        }
    }
}

/// N.I.N.A.'s `$$TOKEN$$` patterns and Ferrosky's `{token}` templates.
const TOKENS: &[(&str, &str)] = &[
    ("APPLICATIONSTARTDATE", "applicationStartDate"),
    ("BINNING", "binning"),
    ("CAMERA", "camera"),
    ("DATE", "date"),
    ("DATEMINUS12", "date12"),
    ("DATETIME", "datetime"),
    ("DATEUTC", "dateUtc"),
    ("DSLR_SENSORTEMP", "sensorTempC"),
    ("EXPOSURETIME", "exposureS"),
    ("FILTER", "filter"),
    ("FOCUSERPOSITION", "focuserPosition"),
    ("FOCUSERTEMP", "focuserTempC"),
    ("FRAMENR", "frame:04"),
    ("GAIN", "gain"),
    ("HFR", "hfrPx"),
    ("IMAGETYPE", "type"),
    ("MJD", "mjd"),
    ("OFFSET", "offset"),
    ("PEAKDEC", "peakDec"),
    ("PEAKDECARCSEC", "peakDecArcsec"),
    ("PEAKRA", "peakRa"),
    ("PEAKRAARCSEC", "peakRaArcsec"),
    ("READOUTMODE", "readoutMode"),
    ("RMS", "rmsPx"),
    ("RMSARCSEC", "rmsArcsec"),
    ("ROTATORANGLE", "rotatorAngleDeg"),
    ("SENSORTEMP", "sensorTempC"),
    ("SEQUENCETITLE", "sequenceTitle"),
    ("SQM", "skyQuality"),
    ("STARCOUNT", "starCount"),
    ("TARGETNAME", "target"),
    ("TELESCOPE", "telescope"),
    ("TEMPERATURESETPOINT", "targetTempC"),
    ("TIME", "time"),
    ("TIMEUTC", "timeUtc"),
    ("USBLIMIT", "usbLimit"),
];

/// `None` when the pattern has a token without a counterpart or would not stay below the
/// image folder.
fn template(pattern: &str) -> Option<String> {
    let mut out = String::new();
    for (index, part) in pattern.replace('\\', "/").split("$$").enumerate() {
        if index % 2 == 0 {
            if part.contains(['{', '}', ':']) {
                return None;
            }
            out.push_str(part);
        } else {
            let (_, token) = TOKENS.iter().find(|(nina, _)| *nina == part)?;
            out.push('{');
            out.push_str(token);
            out.push('}');
        }
    }
    let out = out.trim_matches('/').to_owned();
    (!out.is_empty() && out.len() <= 512 && !out.split('/').any(|s| s == "..")).then_some(out)
}

fn images(root: Node<'_, '_>, r: &mut Reader, s: &mut Settings) -> Option<String> {
    let node = child(root, "ImageFileSettings")?;
    let format = match text(node, "FileType") {
        Some("FITS") => Some(FileFormat::Fits),
        Some("XISF") => Some(FileFormat::Xisf),
        Some("TIFF") => Some(FileFormat::Tiff),
        _ => None,
    };
    if let Some(format) = format {
        s.imaging.file_format = format;
        r.take("fileFormat", text(node, "FileType").unwrap_or_default());
    }
    let compression = match text(node, "FITSCompressionType") {
        Some("RICE") => Some(FitsCompression::Rice),
        Some("GZIP1" | "GZIP2") => Some(FitsCompression::Gzip),
        _ => None,
    };
    if let Some(compression) = compression {
        s.imaging.fits.compression = compression;
        r.take(
            "fitsCompression",
            text(node, "FITSCompressionType").unwrap_or_default(),
        );
    }
    let names = &mut s.imaging.name_templates;
    let main = text(node, "FilePattern");
    for (field, source, target) in [
        ("nameLight", main, &mut names.light),
        (
            "nameDark",
            text(node, "FilePatternDARK").or(main),
            &mut names.dark,
        ),
        (
            "nameFlat",
            text(node, "FilePatternFLAT").or(main),
            &mut names.flat,
        ),
        (
            "nameBias",
            text(node, "FilePatternBIAS").or(main),
            &mut names.bias,
        ),
    ] {
        let Some(source) = source else { continue };
        match template(source) {
            Some(converted) => {
                *target = converted;
                r.take(field, shorten(target));
            }
            None => r.skip(field, shorten(source), "noEquivalent"),
        }
    }
    text(node, "FilePath").map(str::to_owned)
}

fn solver(root: Node<'_, '_>, r: &mut Reader) {
    if let Some(node) = child(root, "PlateSolveSettings")
        && let Some(kind) = text(node, "PlateSolverType")
    {
        // Solvers are set up once for the whole daemon, not per profile.
        r.skip("solver", kind, "daemonWide");
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // Ranges are checked first.
fn flats(root: Node<'_, '_>, r: &mut Reader, filters: &[FilterSettings]) -> Vec<TrainedFlat> {
    let Some(list) =
        child(root, "FlatDeviceSettings").and_then(|n| child(n, "TrainedFlatExposureSettings"))
    else {
        return Vec::new();
    };
    let mut flats = Vec::new();
    for node in list.children().filter(Node::is_element).take(MAX_FLATS) {
        let position = integer(node, "Filter").unwrap_or(-1);
        let filter = filters.iter().find(|f| i64::from(f.slot) == position);
        let name = filter.map(|f| f.name.clone());
        let label = name.clone().unwrap_or_else(|| "-".to_owned());
        let exposure = number(node, "Time").filter(|v| (0.000_001..=3600.0).contains(v));
        // A filter the wheel no longer has would train the wrong one.
        let Some(exposure_s) = exposure.filter(|_| position < 0 || filter.is_some()) else {
            r.lines
                .push(ImportLine::skip("trainedFlat", "", "invalid").named(label));
            continue;
        };
        let setting = |field: &str| {
            integer(node, field)
                .filter(|v| *v >= 0)
                .and_then(|v| i32::try_from(v).ok())
        };
        let binning = child(node, "Binning")
            .and_then(|b| integer(b, "x"))
            .filter(|v| (1..=16).contains(v))
            .unwrap_or(1) as u8;
        let flat = TrainedFlat {
            filter: filter.map(|f| f.id),
            filter_name: name,
            binning,
            gain: setting("Gain"),
            offset: setting("Offset"),
            brightness: integer(node, "Brightness")
                .and_then(|v| u32::try_from(v).ok())
                .unwrap_or(0),
            exposure_s,
        };
        r.lines.push(
            ImportLine::take(
                "trainedFlat",
                format!("{binning}x{binning}, {exposure_s} s, {}", flat.brightness),
            )
            .named(label),
        );
        flats.push(flat);
    }
    flats
}

fn devices(root: Node<'_, '_>, r: &mut Reader) {
    for (section, label) in [
        ("CameraSettings", "camera"),
        ("TelescopeSettings", "mount"),
        ("FilterWheelSettings", "filterWheel"),
        ("FocuserSettings", "focuser"),
        ("RotatorSettings", "rotator"),
        ("FlatDeviceSettings", "flatDevice"),
        ("DomeSettings", "dome"),
        ("SafetyMonitorSettings", "safetyMonitor"),
        ("SwitchSettings", "switch"),
        ("WeatherDataSettings", "weather"),
    ] {
        let Some(node) = child(root, section) else {
            continue;
        };
        let id = text(node, "Id").filter(|id| *id != "No_Device");
        if let Some(device) = id.and(text(node, "LastDeviceName").or(id)) {
            r.lines
                .push(ImportLine::skip("device", shorten(device), "chooseDevice").named(label));
        }
    }
    if let Some(name) = child(root, "GuiderSettings").and_then(|n| text(n, "GuiderName"))
        && name != "No_Guider"
    {
        r.lines
            .push(ImportLine::skip("device", shorten(name), "chooseDevice").named("guider"));
    }
}
