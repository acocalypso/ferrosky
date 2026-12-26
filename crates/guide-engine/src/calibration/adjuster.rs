// SPDX-License-Identifier: MPL-2.0 AND BSD-3-Clause
// Copyright (c) 2012 Bret McKee
// Copyright (c) 2006-2010 Craig Stark
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Calibration/CalibrationAdjuster.cs (PHD2 src/mount.cpp a6c02722)

//! Port of `Calibration/CalibrationAdjuster.cs` (PHD2 `AdjustCalibrationForScopePointing`,
//! `FlipCalibration`).

use std::f64::consts::PI;

use serde::{Deserialize, Serialize};

use super::calibration_data::{CalibrationData, GuideParity};
use super::mount_transform::{degrees, norm, norm_angle, radians};
use crate::core::directions::PierSide;
use crate::core::hardware::MountSnapshot;

/// Enable dec compensation when calibration declination is less than this (60°, PHD2
/// `Scope::DEC_COMP_LIMIT`).
pub const DEC_COMP_LIMIT: f64 = PI / 2.0 * 2.0 / 3.0;

/// The largest rotator move that leaves the calibration as it is (degrees), so that readout
/// jitter does not change it. With an off-axis guider a few thousand pixels off the optical axis,
/// 0.1° already moves the star by several pixels.
pub const ROTATOR_TOLERANCE_DEG: f64 = 0.05;

/// Alerts raised when adapting a stored calibration to the current pointing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CalibrationAlertType {
    /// Mount guide speeds differ by more than 5 % from calibration time.
    GuideSpeedChanged,
    /// The calibration has no pier side information, so meridian flips cannot be handled.
    NoPierSideInformation,
    /// Pixel size changed (≥ 1 µm): calibration invalidated.
    PixelSizeChanged,
    /// Binning differs from calibration: rates were rescaled.
    BinningChanged,
    /// The calibration was flipped for the opposite pier side.
    Flipped,
    /// The calibration has no rotator angle, and the current one is taken as its own. PHD2 asks
    /// for a new calibration instead. Shown when the rotator turns the guide camera, since a turn
    /// since the calibration is then missed.
    RotatorPositionUnknown,
    /// Calibration angles were rotated by the rotator delta.
    RotatorAdjusted,
    /// Calibration declination beyond ±60°: Dec compensation skipped, recalibration needed.
    CalibrationTooFarFromEquator,
    /// The Dec self-check detected inverted Dec corrections after a flip.
    DecInverted,
    /// The rotator moved, but it does not turn the guide camera: the calibration only takes its
    /// new angle.
    RotatorFollowed,
}

/// Whether the rotator turns the guide camera, and which way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum RotatorGuideCamera {
    /// It does not: a guide scope, or a rotator between the off-axis guider and the imaging
    /// camera, which turns only the imaging camera. The calibration keeps its angles when the
    /// rotator moves.
    #[default]
    No,
    /// It does (the off-axis guider sits behind the rotator in the light path): the calibration
    /// turns against the rotator's move, as PHD2 turns it.
    Yes,
    /// As `Yes`, the calibration turning the other way (e.g. a rotator set to reverse).
    Reversed,
}

/// An alert from [`adjust_for_scope_pointing`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalibrationAlert {
    /// Alert type.
    pub alert_type: CalibrationAlertType,
    /// Stable code.
    pub code: String,
    /// User-facing message (PHD2 text where PHD2 has one).
    pub message: String,
    /// False for purely informational entries PHD2 only writes to its debug log.
    pub show_to_user: bool,
}

impl CalibrationAlert {
    fn new(alert_type: CalibrationAlertType, code: &str, message: String, show: bool) -> Self {
        Self {
            alert_type,
            code: code.to_string(),
            message,
            show_to_user: show,
        }
    }
}

/// Current pointing and equipment state for [`adjust_for_scope_pointing`].
#[derive(Debug, Clone, Copy, PartialEq)]
#[allow(clippy::struct_excessive_bools, reason = "1:1 port of the C# record")]
pub struct ScopePointing {
    /// Mount state (declination, pier side, guide rates, rotator).
    pub mount: MountSnapshot,
    /// Current camera binning (default 1).
    pub binning: i32,
    /// Current (unbinned) camera pixel size, µm; 0 = unknown (no check).
    pub pixel_size_um: f64,
    /// Mechanical rotator angle in degrees, `None` falls back to the mount snapshot's angle.
    pub rotator_angle_deg: Option<f64>,
    /// Whether the rotator turns the guide camera (default: it does not).
    pub rotator_turns_guide_camera: RotatorGuideCamera,
    /// PHD2 `CalibrationFlipRequiresDecFlip` (per-mount setting).
    pub dec_flip_required: bool,
    /// PHD2 `UseDecComp` (default on).
    pub dec_compensation_enabled: bool,
    /// PHD2 `CanReportPosition`: whether mount guide rates may be compared (default true).
    pub can_report_position: bool,
}

impl ScopePointing {
    /// Pointing with the C# defaults for everything but the mount.
    #[must_use]
    pub fn new(mount: MountSnapshot) -> Self {
        Self {
            mount,
            binning: 1,
            pixel_size_um: 0.0,
            rotator_angle_deg: None,
            rotator_turns_guide_camera: RotatorGuideCamera::No,
            dec_flip_required: false,
            dec_compensation_enabled: true,
            can_report_position: true,
        }
    }
}

/// A rotator move a calibration was turned for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RotatorTurn {
    /// Mechanical rotator angle the calibration had (degrees).
    pub from_deg: f64,
    /// Mechanical rotator angle now (degrees).
    pub to_deg: f64,
    /// How far the calibration's angles were turned (degrees).
    pub calibration_turn_deg: f64,
}

/// Result of [`adjust_for_scope_pointing`].
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::struct_excessive_bools, reason = "1:1 port of the C# record")]
pub struct CalibrationAdjustment {
    /// Adjusted calibration to persist and use (`x_rate` NOT dec-compensated, as PHD2 `m_cal`).
    pub calibration: CalibrationData,
    /// RA rate to use for guiding (dec-compensated when applicable, PHD2 `m_xRate`).
    pub effective_x_rate: f64,
    /// False when the calibration must not be used (pixel size / image scale change).
    pub is_valid: bool,
    /// True when the calibration was flipped for the other pier side (start the Dec self-check).
    pub flipped: bool,
    /// True when `effective_x_rate` was dec-compensated.
    pub dec_compensated: bool,
    /// Alerts in PHD2 order.
    pub alerts: Vec<CalibrationAlert>,
    /// True when the calibration differs from the stored one.
    pub calibration_changed: bool,
    /// The rotator move the calibration was turned for, `None` when it was not turned.
    pub rotator_turn: Option<RotatorTurn>,
}

impl CalibrationAdjustment {
    /// Calibration with `x_rate` replaced by `effective_x_rate`.
    #[must_use]
    pub fn effective(&self) -> CalibrationData {
        CalibrationData {
            x_rate: self.effective_x_rate,
            ..self.calibration.clone()
        }
    }
}

/// PHD2 `FlipCalibration`: `x_angle += π`; `y_angle += π` only when `dec_flip_required`.
#[must_use]
pub fn flip_calibration(cal: &CalibrationData, dec_flip_required: bool) -> CalibrationData {
    let new_x = cal.x_angle + PI;
    let mut new_y = cal.y_angle;

    if dec_flip_required {
        new_y += PI;
    }

    // Dec polarity changes when pier side changes, i.e. if Guide(NORTH) moves the star north on
    // one side, then Guide(NORTH) will move the star south on the other side of the pier. For
    // mounts with CalibrationFlipRequiresDecFlip, the parity does not change after the flip.
    let new_dec_parity = if dec_flip_required {
        cal.dec_guide_parity
    } else {
        opposite_parity(cal.dec_guide_parity)
    };

    CalibrationData {
        x_angle: norm_angle(new_x),
        y_angle: norm_angle(new_y),
        pier_side: cal.pier_side.opposite(),
        dec_guide_parity: new_dec_parity,
        ..cal.clone()
    }
}

/// Inverts the Dec axis (`y_angle += π`, Dec parity inverted). Used when the post-flip Dec
/// self-check (`DecFlipVerifier`) finds that Dec corrections have the wrong sign; the host should
/// also toggle the per-mount `DecFlipRequired` setting.
#[must_use]
pub fn invert_dec(cal: &CalibrationData) -> CalibrationData {
    CalibrationData {
        y_angle: norm_angle(cal.y_angle + PI),
        dec_guide_parity: opposite_parity(cal.dec_guide_parity),
        ..cal.clone()
    }
}

/// Even and odd swap, the others stay.
#[must_use]
pub fn opposite_parity(p: GuideParity) -> GuideParity {
    match p {
        GuideParity::Even => GuideParity::Odd,
        GuideParity::Odd => GuideParity::Even,
        _ => p,
    }
}

/// True for East/West or West/East.
#[must_use]
pub fn is_opposite_side(a: PierSide, b: PierSide) -> bool {
    (a == PierSide::East && b == PierSide::West) || (a == PierSide::West && b == PierSide::East)
}

/// Adapts a stored calibration to the current pointing when guiding starts (port of
/// `Mount::AdjustCalibrationForScopePointing`): guide rate change alert, missing pier side alert,
/// pixel size and binning changes, pier flip, rotator delta and declination compensation, in PHD2
/// order.
#[must_use]
#[allow(clippy::too_many_lines, reason = "1:1 port of the C# method")]
pub fn adjust_for_scope_pointing(
    stored: &CalibrationData,
    pointing: &ScopePointing,
) -> CalibrationAdjustment {
    let mut alerts: Vec<CalibrationAlert> = Vec::new();
    let mut cal = stored.clone();
    let mut valid = stored.is_valid();
    let mut changed = false;
    let mut flipped = false;
    let mount = &pointing.mount;
    let new_declination = mount.declination_deg.map(radians);
    let new_pier_side = mount.pier_side;
    let new_rotator_angle = pointing.rotator_angle_deg.or(mount.rotator_angle_deg);
    let binning = pointing.binning;

    // See if the user has changed mount guide speeds after the last calibration. If so, raise an
    // alert that can't be avoided
    if pointing.can_report_position
        && let (Some(cal_ra), Some(cal_dec), Some(curr_ra), Some(curr_dec)) = (
            cal.guide_rate_ra.filter(|v| *v > 0.0),
            cal.guide_rate_dec.filter(|v| *v > 0.0),
            mount.guide_rate_ra,
            mount.guide_rate_dec,
        )
        && ((1.0 - curr_ra / cal_ra).abs() > 0.05 || (1.0 - curr_dec / cal_dec).abs() > 0.05)
    {
        alerts.push(CalibrationAlert::new(
            CalibrationAlertType::GuideSpeedChanged,
            "CAL_GUIDE_SPEED_CHANGED",
            "Mount guide speeds are different from those used in last calibration.  Do a new calibration or reset \
             mount guide speed settings to previous values. "
                .to_string(),
            true,
        ));
    }

    if new_pier_side != PierSide::Unknown && cal.pier_side == PierSide::Unknown {
        alerts.push(CalibrationAlert::new(
            CalibrationAlertType::NoPierSideInformation,
            "CAL_NO_PIER_SIDE",
            "Current calibration did not have side-of-pier information, so the guider can't automatically correct for \
             meridian flips. You should do a fresh calibration to correct this problem."
                .to_string(),
            true,
        ));
    }

    // Compensate for binning or pixel size changes.
    let mut scale_adjustment = 1.0;

    // Deviation from PHD2: PHD2 compares the camera-reported pixel size with the profile pixel
    // size; we compare the current pixel size with the one stored in the calibration (same 1 µm
    // threshold).
    if pointing.pixel_size_um > 0.0
        && cal.pixel_size_um > 0.0
        && (pointing.pixel_size_um - cal.pixel_size_um).abs() >= 1.0
    {
        alerts.push(CalibrationAlert::new(
            CalibrationAlertType::PixelSizeChanged,
            "CAL_PIXEL_SIZE_CHANGED",
            "Profile pixel size doesn't match camera-reported pixel size.  Re-calibrate to restore correct guiding."
                .to_string(),
            true,
        ));
        scale_adjustment = pointing.pixel_size_um / cal.pixel_size_um;
    }

    if binning != cal.binning && cal.is_valid() && binning > 0 && cal.binning > 0 {
        // Deviation from PHD2: PHD2 computes the scale adjustment with integer division
        // (binning / m_cal.binning) and then treats any binning change as an image scale change
        // that clears the calibration. As agreed in ARCHITECTURE.md ("Calibration") we keep the
        // rescaled calibration and only raise an advisory.
        let adj = f64::from(cal.binning) / f64::from(binning);
        alerts.push(CalibrationAlert::new(
            CalibrationAlertType::BinningChanged,
            "CAL_BINNING_CHANGED",
            format!(
                "Binning changed from {} to {binning} since calibration; calibration rates were rescaled.",
                cal.binning
            ),
            true,
        ));
        changed = true;
        cal = CalibrationData {
            x_rate: cal.x_rate * adj,
            y_rate: if cal.has_dec_calibration() {
                cal.y_rate * adj
            } else {
                cal.y_rate
            },
            binning,
            pixel_scale: if cal.pixel_scale > 0.0 {
                cal.pixel_scale / adj
            } else {
                cal.pixel_scale
            },
            ..cal
        };
    }

    // If the image scale has changed, the calibration is cleared (PHD2 HandleImageScaleChange)
    if (scale_adjustment - 1.0).abs() >= 0.01 {
        valid = false;
    }

    if is_opposite_side(new_pier_side, cal.pier_side) && valid {
        let before = cal.clone();
        cal = flip_calibration(&cal, pointing.dec_flip_required);
        changed = true;
        flipped = true;
        alerts.push(CalibrationAlert::new(
            CalibrationAlertType::Flipped,
            "CAL_FLIPPED",
            format!(
                "Calibration flipped: {:?}({:.0},{:.0}) -> {:?}({:.0},{:.0})",
                before.pier_side,
                degrees(before.x_angle),
                degrees(before.y_angle),
                cal.pier_side,
                degrees(cal.x_angle),
                degrees(cal.y_angle)
            ),
            false,
        ));
    }

    let mut rotator_turn: Option<RotatorTurn> = None;
    if let Some(rot) = new_rotator_angle {
        let turns_guide_camera = pointing.rotator_turns_guide_camera != RotatorGuideCamera::No;
        if let Some(cal_rot) = cal.rotator_angle_deg {
            if turns_guide_camera {
                // the mechanical angle, so the shorter way round
                let mut da = norm(rot - cal_rot, -180.0, 180.0);
                if pointing.rotator_turns_guide_camera == RotatorGuideCamera::Reversed {
                    da = -da;
                }

                if da.abs() > ROTATOR_TOLERANCE_DEG {
                    let turn = radians(da);
                    changed = true;
                    cal = CalibrationData {
                        x_angle: norm_angle(cal.x_angle - turn),
                        y_angle: norm_angle(cal.y_angle - turn),
                        rotator_angle_deg: Some(rot),
                        ..cal
                    };
                    // the guider tells the user, together with the new guide star a rotation
                    // also needs
                    rotator_turn = Some(RotatorTurn {
                        from_deg: cal_rot,
                        to_deg: rot,
                        calibration_turn_deg: -da,
                    });
                    alerts.push(CalibrationAlert::new(
                        CalibrationAlertType::RotatorAdjusted,
                        "CAL_ROTATOR_ADJUSTED",
                        format!(
                            "Rotator moved from {cal_rot:.1}° to {rot:.1}°; the calibration was turned by {:.1}° with the guide camera.",
                            -da
                        ),
                        false,
                    ));
                }
            } else {
                // the angle follows the rotator, so that switching to Yes later turns from the
                // current angle
                let moved = norm(rot - cal_rot, -180.0, 180.0);
                if moved.abs() > ROTATOR_TOLERANCE_DEG {
                    alerts.push(CalibrationAlert::new(
                        CalibrationAlertType::RotatorFollowed,
                        "CAL_ROTATOR_FOLLOWED",
                        format!(
                            "Rotator moved from {cal_rot:.1}° to {rot:.1}°; the guide camera does not turn with it."
                        ),
                        false,
                    ));
                    cal.rotator_angle_deg = Some(rot);
                    changed = true;
                }
            }
        } else {
            // Deviation from PHD2, which asks for a new calibration when the calibration has no
            // rotator position. Here the current angle becomes the calibration's. When the guide
            // camera turns with the rotator the user is told, since a turn since the calibration
            // is not known
            let mut message = format!(
                "Calibration without rotator position; the current one ({rot:.1}°) is taken as its own."
            );
            if turns_guide_camera {
                message.push_str(
                    " Calibrate again if the guide camera was turned since this calibration.",
                );
            }

            alerts.push(CalibrationAlert::new(
                CalibrationAlertType::RotatorPositionUnknown,
                "CAL_ROTATOR_UNKNOWN",
                message,
                turns_guide_camera,
            ));
            cal.rotator_angle_deg = Some(rot);
            changed = true;
        }
    }

    // Compensate RA guide rate for declination if the declination changed and we know both the
    // calibration declination and the current declination. The adjusted xRate is never persisted.
    let mut dec_comp = false;
    let mut effective_x_rate = cal.x_rate;
    if let (Some(mut new_dec), Some(cal_dec)) = (new_declination, cal.declination) {
        #[allow(clippy::float_cmp, reason = "C# `newDec != calDec`")]
        let differs = new_dec != cal_dec;
        if differs {
            // avoid division by zero and gross errors. If the user didn't calibrate somewhere
            // near the celestial equator, we don't do this
            if cal_dec.abs() > DEC_COMP_LIMIT {
                alerts.push(CalibrationAlert::new(
                    CalibrationAlertType::CalibrationTooFarFromEquator,
                    "CAL_TOO_FAR_FROM_EQUATOR",
                    "Calibration was too far from equator, recalibration is needed.".to_string(),
                    true,
                ));
            } else if pointing.dec_compensation_enabled {
                // Don't do a full dec comp too close to pole - xRate will become a huge number
                new_dec = f64::max(radians(-89.0), f64::min(radians(89.0), new_dec));
                effective_x_rate = cal.x_rate / cal_dec.cos() * new_dec.cos();
                dec_comp = true;
            }
        }
    }

    let calibration_changed = changed;
    CalibrationAdjustment {
        calibration: cal,
        effective_x_rate,
        is_valid: valid,
        flipped,
        dec_compensated: dec_comp,
        alerts,
        calibration_changed,
        rotator_turn,
    }
}
