// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) the N.I.N.A. Three Point Polar Alignment contributors
// Ported-From: nina.plugin.polaralignment@e5afbf54 NINA.Plugins.PolarAlignment.Test/TPAPAReferenceStarTrackingTest.cs

use ferrosky_core::coords::{Epoch, Equatorial};
use ferrosky_core::units::Angle;
use ferrosky_platesolve::Parity;
use ferrosky_polar::workflow::reference_star::{ReferenceFrame, ReferenceStarTracker};
use jiff::{SignedDuration, Timestamp};

struct TrackingFixture {
    tracker: ReferenceStarTracker,
    frame: ReferenceFrame,
    now: Timestamp,
    detection_call_count: usize,
    last_detection_reference: Option<(f64, f64)>,
}

impl TrackingFixture {
    fn new() -> Self {
        Self {
            tracker: ReferenceStarTracker::default(),
            frame: ReferenceFrame {
                sky_center: coordinates(10.0, 20.0),
                center: (2000.0, 1500.0),
                width: 4000,
                height: 3000,
                scale_arcsec_per_px: [2.0; 2],
                // The upstream fixture uses image X west and image Y south at rotation zero.
                position_angle: Angle::from_deg(180.0),
                parity: Parity::Positive,
            },
            now: "2026-07-15T00:00:00Z".parse().unwrap(),
            detection_call_count: 0,
            last_detection_reference: None,
        }
    }

    fn update(&mut self, field_center: Equatorial) -> (f64, f64) {
        self.frame.sky_center = field_center;
        let calls = &mut self.detection_call_count;
        let last = &mut self.last_detection_reference;
        self.tracker.update(self.frame, self.now, |near| {
            *calls += 1;
            *last = Some(near);
            Some(detected(near))
        })
    }

    fn manual_lock(&mut self, field_center: Equatorial, near: (f64, f64)) {
        self.frame.sky_center = field_center;
        self.detection_call_count += 1;
        self.last_detection_reference = Some(near);
        assert!(self.tracker.lock(self.frame, self.now, detected(near)));
    }

    fn advance(&mut self, seconds: i64) {
        self.now = self
            .now
            .checked_add(SignedDuration::from_secs(seconds))
            .unwrap();
    }
}

fn coordinates(ra: f64, dec: f64) -> Equatorial {
    Equatorial {
        ra: Angle::from_deg(ra),
        dec: Angle::from_deg(dec),
        epoch: Epoch::J2000,
    }
}

fn detected(near: (f64, f64)) -> (f64, f64) {
    (near.0 + 3.0, near.1 - 2.0)
}

fn close(actual: (f64, f64), expected: (f64, f64)) {
    assert!(
        (actual.0 - expected.0).abs() < 1e-6,
        "{actual:?} != {expected:?}"
    );
    assert!(
        (actual.1 - expected.1).abs() < 1e-6,
        "{actual:?} != {expected:?}"
    );
}

#[test]
fn correction_frames_without_manual_lock_use_center_without_detection() {
    let mut fixture = TrackingFixture::new();
    fixture.update(coordinates(10.0, 20.0));
    fixture.advance(121);
    close(
        fixture.update(coordinates(40.0, -10.0)),
        fixture.frame.center,
    );
    assert_eq!(fixture.detection_call_count, 0);
    assert!(fixture.tracker.coordinates().is_none());
}

#[test]
fn correction_frames_with_manual_lock_project_coordinate_without_redetection() {
    let mut fixture = TrackingFixture::new();
    fixture.manual_lock(coordinates(10.0, 20.0), (2200.0, 1300.0));
    let manually_selected_coordinates = fixture.tracker.coordinates();
    let current_field = coordinates(10.0, 20.2);
    fixture.update(current_field);
    let position = fixture.update(current_field);
    assert_eq!(fixture.detection_call_count, 1);
    close(position, (2_202.999_924_420_651_5, 1_657.999_746_787_155_3));
    assert_eq!(fixture.tracker.coordinates(), manually_selected_coordinates);
}

#[test]
fn correction_frame_manual_lock_redetects_after_120_seconds() {
    let mut fixture = TrackingFixture::new();
    let field = coordinates(10.0, 20.0);
    fixture.manual_lock(field, (2200.0, 1300.0));
    fixture.advance(119);
    fixture.update(field);
    assert_eq!(fixture.detection_call_count, 1);

    fixture.advance(1);
    fixture.update(field);
    assert_eq!(fixture.detection_call_count, 2);
    close(fixture.last_detection_reference.unwrap(), (2203.0, 1298.0));
}

#[test]
fn correction_frame_manual_lock_redetects_after_field_shift_over_half_degree() {
    let mut fixture = TrackingFixture::new();
    fixture.manual_lock(coordinates(10.0, 20.0), (2200.0, 1300.0));
    fixture.update(coordinates(10.0, 20.5));
    assert_eq!(fixture.detection_call_count, 1);
    fixture.update(coordinates(10.0, 20.51));
    assert_eq!(fixture.detection_call_count, 2);
}

#[test]
fn correction_frame_manual_lock_outside_image_redetects_at_center_and_keeps_lock() {
    let mut fixture = TrackingFixture::new();
    fixture.frame.width = 400;
    fixture.frame.height = 300;
    fixture.frame.center = (200.0, 150.0);
    fixture.frame.scale_arcsec_per_px = [1.0; 2];
    fixture.manual_lock(coordinates(10.0, 20.0), fixture.frame.center);
    let original_coordinates = fixture.tracker.coordinates();

    let shifted_field = coordinates(10.0, 20.1);
    fixture.update(shifted_field);
    assert_eq!(fixture.detection_call_count, 2);
    close(
        fixture.last_detection_reference.unwrap(),
        fixture.frame.center,
    );
    assert!(fixture.tracker.coordinates().is_some());
    assert_ne!(fixture.tracker.coordinates(), original_coordinates);

    fixture.update(shifted_field);
    assert_eq!(fixture.detection_call_count, 2);
}

#[test]
fn manual_relock_resets_redetection_time_baseline() {
    let mut fixture = TrackingFixture::new();
    let field = coordinates(10.0, 20.0);
    fixture.manual_lock(field, (2200.0, 1300.0));
    fixture.advance(119);
    fixture.manual_lock(field, (2300.0, 1400.0));
    fixture.advance(1);
    fixture.update(field);
    assert_eq!(fixture.detection_call_count, 2);
}
