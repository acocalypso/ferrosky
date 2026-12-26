// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Profiles, horizon files and target lists of N.I.N.A.

use ferrosky_nina_import::files::{
    self, FileError, ImportLine, LineStatus, Parsed, Payload, ProfileImport, TargetImport,
};
use ferrosky_profile::{FileFormat, HorizonPoint};

fn profile(parsed: &Parsed) -> &ProfileImport {
    let Payload::Profile(profile) = &parsed.payload else {
        panic!("not a profile");
    };
    profile
}

fn targets(parsed: &Parsed) -> &TargetImport {
    let Payload::Targets(targets) = &parsed.payload else {
        panic!("not targets");
    };
    targets
}

fn line<'a>(parsed: &'a Parsed, field: &str) -> &'a ImportLine {
    parsed
        .lines
        .iter()
        .find(|line| line.field == field)
        .unwrap_or_else(|| panic!("no line {field}: {:?}", parsed.lines))
}

#[test]
fn a_profile_becomes_the_settings_of_a_new_profile() {
    let parsed = files::parse("a.profile", include_str!("fixtures/backyard.profile")).unwrap();
    let import = profile(&parsed);
    let s = &import.settings;
    assert_eq!(import.name, "Backyard 533");
    assert_eq!(s.validate(), Vec::new());
    assert_eq!(s.site.name, "Garden");
    assert!((s.site.latitude_deg - 47.5).abs() < 1e-9);
    assert!((s.telescope.focal_length_mm - 400.0).abs() < 1e-9);
    assert!((s.telescope.aperture_mm - 80.0).abs() < 1e-9);
    assert_eq!(s.telescope.flip_latest_minutes, Some(12.0));
    assert!(s.telescope.flip_autofocus);
    assert_eq!(s.camera.gain, Some(100));
    assert!((s.camera.cooling_duration_s - 300.0).abs() < 1e-9);
    assert_eq!(s.filters.len(), 2);
    assert_eq!(s.filters[1].focus_offset_steps, -35);
    let exposure = |i: usize| s.filters[i].autofocus.as_ref().unwrap().exposure_s;
    assert_eq!((exposure(0), exposure(1)), (Some(4.0), Some(10.0)));
    assert_eq!(s.autofocus.samples, 11);
    assert_eq!(s.autofocus.step_size, 60);
    assert_eq!(s.imaging.file_format, FileFormat::Xisf);
    assert_eq!(
        s.imaging.name_templates.light,
        "{date12}/{target}/{type}_{filter}_{frame:04}"
    );
    assert_eq!(line(&parsed, "nameDark").status, LineStatus::Skip);
    assert_eq!(import.image_folder.as_deref(), Some("Z:\\astro"));
    // No device is taken over, not even the simulator of a new profile.
    assert_eq!(s.devices.camera.device_id, None);
    assert_eq!(s.devices.mount.device_id, None);
    let devices: Vec<_> = parsed
        .lines
        .iter()
        .filter(|l| l.field == "device")
        .map(|l| l.value.as_str())
        .collect();
    assert_eq!(
        devices,
        ["ASI533MC Pro", "EQ6-R", "ZWO.EFW", "ASCOM.Focuser", "PHD2"]
    );
    assert_eq!(import.flats.len(), 1);
    let flat = &import.flats[0];
    assert_eq!(flat.filter, Some(s.filters[1].id));
    assert_eq!(
        (flat.gain, flat.offset, flat.brightness),
        (Some(100), None, 40)
    );
    assert!(
        parsed
            .lines
            .iter()
            .any(|l| l.field == "trainedFlat" && l.status == LineStatus::Skip)
    );
}

#[test]
fn a_fresh_profile_without_values_stays_valid() {
    let text = "<Profile><Name>x</Name><AstrometrySettings><Latitude>0</Latitude>\
        <Longitude>0</Longitude></AstrometrySettings><TelescopeSettings>\
        <FocalLength>NaN</FocalLength></TelescopeSettings></Profile>";
    let parsed = files::parse("x.profile", text).unwrap();
    assert_eq!(profile(&parsed).settings.validate(), Vec::new());
    assert_eq!(line(&parsed, "latitude").status, LineStatus::Skip);
    assert!(!profile(&parsed).settings.site.is_configured());
}

#[test]
fn horizon_files_of_nina_are_read() {
    let parsed =
        files::parse("h.hrz", "# my horizon\n90,20\n180\t30\n270 ; 25\nfoo bar\n").unwrap();
    let Payload::Horizon(horizon) = &parsed.payload else {
        panic!("not a horizon");
    };
    let point = |azimuth_deg, altitude_deg| HorizonPoint {
        azimuth_deg,
        altitude_deg,
    };
    // North is filled from the nearest point, as N.I.N.A. does.
    assert_eq!(
        horizon,
        &[
            point(0.0, 20.0),
            point(90.0, 20.0),
            point(180.0, 30.0),
            point(270.0, 25.0)
        ]
    );
    assert_eq!(line(&parsed, "horizonLines").value, "1");
    let parsed = files::parse("m.hpts", "[[10, 0], [12, 90], [15, 360]]").unwrap();
    let Payload::Horizon(horizon) = &parsed.payload else {
        panic!("not a horizon");
    };
    assert_eq!(horizon.len(), 3);
    assert!(horizon[2].azimuth_deg < 360.0);
}

#[test]
fn a_target_set_gives_targets_and_a_sequence() {
    let text = include_str!("fixtures/targets.ninaTargetSet");
    let parsed = files::parse("t.ninaTargetSet", text).unwrap();
    let import = targets(&parsed);
    assert_eq!(import.targets.len(), 2);
    assert!((import.targets[0].ra_deg - 10.6833).abs() < 0.001);
    assert_eq!(import.targets[0].rotation_deg, Some(35.0));
    assert!((import.targets[1].dec_deg + 25.2833).abs() < 0.001);
    let sequence = import.sequence.as_ref().unwrap().to_string();
    for kind in ["M 31", "Sculptor", "\"exposureS\":180.0"] {
        assert!(sequence.contains(kind), "{kind}: {sequence}");
    }
    assert!(
        parsed
            .lines
            .iter()
            .any(|l| l.reason.as_deref() == Some("lightsOnly"))
    );
    assert_eq!(line(&parsed, "delay").status, LineStatus::Skip);
    // The same file gives the same document.
    let again = files::parse("t.ninaTargetSet", text).unwrap();
    assert_eq!(targets(&again).sequence, import.sequence);
}

#[test]
fn a_telescopius_list_gives_targets() {
    let parsed = files::parse("list.csv", include_str!("fixtures/telescopius.csv")).unwrap();
    let import = targets(&parsed);
    assert_eq!(import.targets.len(), 3);
    assert!((import.targets[0].ra_deg - 10.6833).abs() < 0.001);
    assert!((import.targets[0].dec_deg - 41.2692).abs() < 0.001);
    assert!((import.targets[1].dec_deg + 25.2833).abs() < 0.001);
    assert!(import.sequence.is_none());
    let generic = files::parse("x.txt", "name;ra;dec\nA;10.5;-3").unwrap();
    assert_eq!(targets(&generic).targets[0].ra_deg, 10.5);
}

#[test]
fn hostile_and_foreign_files_are_refused() {
    let entity =
        "<!DOCTYPE Profile [<!ENTITY a \"aaaaaaaaaa\">]><Profile><Name>&a;</Name></Profile>";
    assert!(matches!(
        files::parse("a.profile", entity),
        Err(FileError::Unreadable(_))
    ));
    let external = "<!DOCTYPE p SYSTEM \"file:///etc/passwd\"><Profile/>";
    assert!(matches!(
        files::parse("a.profile", external),
        Err(FileError::Unreadable(_))
    ));
    let large = "x".repeat(files::MAX_FILE_BYTES + 1);
    assert_eq!(
        files::parse("a.hrz", &large).unwrap_err(),
        FileError::TooLarge
    );
    for (name, text) in [
        ("a.xml", "<html/>"),
        ("a.txt", "hello"),
        ("a.hrz", ""),
        ("a.csv", "x,y\n1,2"),
    ] {
        assert_eq!(
            files::parse(name, text).unwrap_err(),
            FileError::UnknownFormat,
            "{name}"
        );
    }
    assert!(files::parse("a.profile", "<Profile><Name>").is_err());
    // Very deep nesting ends in an error or an empty profile, not in a crash.
    let deep = format!(
        "<Profile>{}{}</Profile>",
        "<a>".repeat(200_000),
        "</a>".repeat(200_000)
    );
    assert!(files::parse("a.profile", &deep).is_err());
    let path = "<Profile><Name>..</Name><ImageFileSettings><FilePattern>..\\..\\$$DATE$$</FilePattern></ImageFileSettings></Profile>";
    let parsed = files::parse("a.profile", path).unwrap();
    assert_eq!(line(&parsed, "nameLight").status, LineStatus::Skip);
}
