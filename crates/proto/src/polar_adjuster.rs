// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Motorized polar alignment adjusters: configuration, state, commands and events.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{Timestamp, Uuid};

/// A family of motorized adjusters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum PolarAdjusterKind {
    /// The knobs are turned by hand.
    #[default]
    None,
    /// Avalon Universal Polar Alignment System.
    AvalonUpa,
    /// Open Automated Polar Alignment.
    Oapa,
    /// `MLAstro` Robotic Polar Alignment.
    MlastroRpa,
    /// Astrophilos Automated Polar Alignment.
    Aapa,
    /// Another program or a plugin moves the axes; it announces itself with
    /// `PUT /polar-alignment/adjuster/controller`.
    External,
    /// Turns the simulated mount base; only in a daemon with simulated devices.
    Simulator,
}

/// How an OAPA axis handles its play when it reverses, in the controller's own alignment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum PolarBacklashMode {
    /// Plain moves.
    Off,
    /// One move, longer by 75 % of the play.
    Soft,
    /// One move, longer by the whole play.
    #[default]
    Full,
    /// Overshoot and return, so that the final approach always comes from the same side.
    Unidirectional,
}

/// Where the value of a calibration parameter came from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum PolarParameterSource {
    /// Factory default; never sent to the controller.
    #[default]
    Default,
    /// Typed in.
    Manual,
    /// Measured by the controller.
    Calibrated,
    /// Computed from the gear train.
    Gear,
}

/// Settings every adjuster has for each axis.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PolarAdjusterAxisSettings {
    /// Controller steps per arcminute, 1 to 100000 (the gear ratio on Avalon). Read-only on AAPA,
    /// where it follows from the gear, and without a meaning on `MLAstro` RPA.
    pub steps_per_unit: f64,
    /// Feed value of a move; `capabilities` names the range. `MLAstro` RPA has one speed level for
    /// both axes: the azimuth value counts, and connecting takes over the level of the device.
    pub speed: u32,
    /// The motor turns the axis the other way round.
    #[serde(default)]
    pub reversed: bool,
    /// Mechanical play in arcminutes, 0 to 90. `MLAstro` RPA compensates it itself.
    #[serde(default)]
    pub backlash: f64,
    /// Play entering the negative direction when it differs; OAPA only.
    #[serde(default)]
    pub backlash_negative: Option<f64>,
}

/// A known reduction from which the steps per arcminute follow.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PolarGearTrain {
    /// Motor turns per axis turn, for example 100 for a 100:1 worm.
    pub ratio: f64,
    /// Full steps per motor turn.
    pub motor_steps: u32,
}

/// OAPA settings of one axis.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct PolarOapaAxisSettings {
    /// Origin of the steps per arcminute.
    pub factor_source: PolarParameterSource,
    /// Origin of the backlash.
    pub backlash_source: PolarParameterSource,
    /// Backlash handling in the controller's alignment.
    pub backlash_mode: PolarBacklashMode,
    /// Microsteps per full step: a power of two up to 256.
    pub microsteps: u16,
    /// Motor current while moving, in mA.
    pub run_current_ma: u32,
    /// Motor current at rest, in percent of the run current.
    pub hold_percent: u32,
    /// When set, the steps per arcminute are computed from it.
    pub gear: Option<PolarGearTrain>,
}

impl Default for PolarOapaAxisSettings {
    fn default() -> Self {
        Self {
            factor_source: PolarParameterSource::Default,
            backlash_source: PolarParameterSource::Default,
            backlash_mode: PolarBacklashMode::Full,
            microsteps: 16,
            run_current_ma: 600,
            hold_percent: 50,
            gear: None,
        }
    }
}

/// Settings only OAPA has.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct PolarOapaSettings {
    /// Azimuth axis.
    pub azimuth: PolarOapaAxisSettings,
    /// Altitude axis.
    pub altitude: PolarOapaAxisSettings,
    /// Largest single correction of the controller's alignment in arcminutes, 1 to 300.
    pub move_cap_arcmin: f64,
}

impl Default for PolarOapaSettings {
    fn default() -> Self {
        Self {
            azimuth: PolarOapaAxisSettings::default(),
            altitude: PolarOapaAxisSettings::default(),
            move_cap_arcmin: 30.0,
        }
    }
}

/// Which axes a correction of `MLAstro` RPA moves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum PolarAxisMode {
    /// Both together.
    #[default]
    Both,
    /// Only the one with the larger error.
    Larger,
}

/// When the altitude axis goes past its target, which takes the play out of it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum PolarOvershoot {
    /// Never.
    Off,
    /// When it moves up.
    Up,
    /// When it moves down.
    #[default]
    Down,
}

/// Settings only `MLAstro` RPA has, all for automated corrections.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct PolarMlastroSettings {
    /// Axes moved per correction.
    pub axis_mode: PolarAxisMode,
    /// Part of the measured error corrected at once, 0.05 to 1.
    pub fraction: f64,
    /// Largest correction of an axis in arcminutes, 1 to 600.
    pub max_step_arcmin: f64,
    /// When the altitude axis overshoots. It then corrects the whole error, not the fraction.
    pub overshoot: PolarOvershoot,
    /// Overshoot upwards in arcminutes, 0 to 120; should be larger than the tolerance.
    pub overshoot_up_arcmin: f64,
    /// Overshoot downwards in arcminutes, 0 to 120; should be larger than the tolerance.
    pub overshoot_down_arcmin: f64,
    /// Turn an axis round once per session when its error grows from the start. Otherwise the
    /// motors stop with an error.
    pub auto_reverse: bool,
}

impl Default for PolarMlastroSettings {
    fn default() -> Self {
        Self {
            axis_mode: PolarAxisMode::Both,
            fraction: 0.75,
            max_step_arcmin: 120.0,
            overshoot: PolarOvershoot::Down,
            overshoot_up_arcmin: 5.0,
            overshoot_down_arcmin: 30.0,
            auto_reverse: false,
        }
    }
}

/// AAPA settings of one axis.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct PolarAapaAxisSettings {
    /// Reduction and motor. The ratio 1 of the factory settings stands for "not set": see
    /// `gearRatioMissing`.
    pub gear: PolarGearTrain,
    /// Microsteps per full step: a power of two up to 256. The value a connected controller
    /// reports wins.
    pub microsteps: u16,
    /// Acceleration in steps per second squared, 10 to 1500.
    pub acceleration: u32,
}

impl Default for PolarAapaAxisSettings {
    fn default() -> Self {
        Self {
            gear: PolarGearTrain {
                ratio: 1.0,
                motor_steps: 200,
            },
            microsteps: 16,
            acceleration: 500,
        }
    }
}

/// Settings only AAPA has.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct PolarAapaSettings {
    /// Azimuth axis.
    pub azimuth: PolarAapaAxisSettings,
    /// Altitude axis.
    pub altitude: PolarAapaAxisSettings,
    /// Largest correction of each axis per measurement in arcminutes, 0.1 to 120.
    pub max_correction_arcmin: f64,
    /// Corrections after which the motors give up; 0 for no limit.
    pub max_iterations: u32,
}

impl Default for PolarAapaSettings {
    fn default() -> Self {
        Self {
            azimuth: PolarAapaAxisSettings::default(),
            altitude: PolarAapaAxisSettings::default(),
            max_correction_arcmin: 30.0,
            max_iterations: 20,
        }
    }
}

/// All settings of an adjuster.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PolarAdjusterSettings {
    /// Azimuth axis.
    pub azimuth: PolarAdjusterAxisSettings,
    /// Altitude axis.
    pub altitude: PolarAdjusterAxisSettings,
    /// Wait after a correction before the next measurement, in seconds, 0 to 60.
    pub settle_s: f64,
    /// OAPA settings; other adjusters ignore them.
    #[serde(default)]
    pub oapa: PolarOapaSettings,
    /// `MLAstro` RPA settings; other adjusters ignore them.
    #[serde(default)]
    pub mlastro: PolarMlastroSettings,
    /// AAPA settings; other adjusters ignore them.
    #[serde(default)]
    pub aapa: PolarAapaSettings,
}

/// An adjuster the daemon can drive.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PolarAdjusterOption {
    /// Value for the configuration.
    pub kind: PolarAdjusterKind,
    /// Product name.
    pub name: String,
    /// It can be on a serial port (`GET /system/serial-ports`).
    pub serial: bool,
    /// It can be in the network.
    pub network: bool,
    /// Where an empty address looks for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_address: Option<String>,
}

/// What answered at the last connection.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PolarAdjusterIdentity {
    /// Name of the controller.
    pub name: String,
    /// Port or network address.
    pub address: String,
    /// Reported firmware version.
    pub firmware: Option<String>,
    /// Largest move cap the controller accepts, in arcminutes.
    pub move_cap_limit_arcmin: f64,
    /// Limitation the user should be told about, in English.
    pub warning: Option<String>,
}

/// What the calibration of an adjuster measures.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum PolarAdjusterCalibration {
    /// There is none.
    #[default]
    None,
    /// The controller measures the steps per arcminute and the backlash of both axes (OAPA).
    /// Known once connected.
    Axes,
    /// The gear ratio of the chosen axis (AAPA).
    GearRatio,
}

/// What the configured adjuster can do.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PolarAdjusterCapabilities {
    /// A position can be stored and returned to.
    pub home: bool,
    /// Backlash of the altitude axis can be configured.
    pub altitude_backlash: bool,
    /// The controller plans the alignment moves itself. Known once connected.
    pub self_aligning: bool,
    /// What a calibration does.
    #[serde(default)]
    pub calibration: PolarAdjusterCalibration,
    /// Lowest accepted speed.
    pub speed_min: u32,
    /// Highest accepted speed.
    pub speed_max: u32,
    /// Largest move of one request in arcminutes.
    pub max_move_arcmin: f64,
}

/// Position of both axes in arcminutes as the controller counts them.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PolarAdjusterPosition {
    /// Azimuth axis.
    pub azimuth_arcmin: f64,
    /// Altitude axis.
    pub altitude_arcmin: f64,
}

/// State of a connected adjuster.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PolarAdjusterStatus {
    /// State word of the controller, for example `Idle` or `Run`.
    pub state: String,
    /// An axis is moving.
    pub moving: bool,
    /// Present position.
    pub position: PolarAdjusterPosition,
    /// Stored home position. It is lost with the connection.
    pub home: Option<PolarAdjusterPosition>,
}

/// What an adjuster is busy with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum PolarAdjusterOperation {
    /// A connection is being opened.
    Connect,
    /// One axis moves by hand control.
    Move,
    /// The axes return to the stored home position.
    Home,
    /// The controller calibrates its axes.
    Calibrate,
    /// An alignment session drives the axes.
    Align,
}

/// Why the adjuster last failed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PolarAdjusterError {
    /// When it happened.
    pub at: Timestamp,
    /// English text.
    pub detail: String,
    /// Stable reason, as in a problem document.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Values for the text of the reason.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub reason_args: BTreeMap<String, String>,
}

/// The motorized adjuster of the active profile. Also the payload of `polar.adjuster`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PolarAdjusterDto {
    /// Configured adjuster; `none` when the knobs are turned by hand.
    pub kind: PolarAdjusterKind,
    /// Serial port, or `host` or `host:port`.
    pub address: String,
    /// Alignment sessions use the motors.
    pub automatic: bool,
    /// The link is open. For `external`: the program has announced itself, is alive and ready.
    pub connected: bool,
    /// The program that announced itself for the kind `external`, whatever kind is configured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub controller: Option<PolarControllerDto>,
    /// What answered, while connected.
    pub identity: Option<PolarAdjusterIdentity>,
    /// Absent without a configured adjuster and for `external`.
    pub capabilities: Option<PolarAdjusterCapabilities>,
    /// Latest state, while connected.
    pub status: Option<PolarAdjusterStatus>,
    /// Settings in force. Absent without a configured adjuster and for `external`.
    pub settings: Option<PolarAdjusterSettings>,
    /// Axes whose gear ratio is not set yet: enter or calibrate it. Until then their moves have
    /// the wrong length and alignment sessions do not use the motors.
    #[serde(default)]
    pub gear_ratio_missing: Vec<PolarAdjusterAxis>,
    /// What it is busy with.
    pub operation: Option<PolarAdjusterOperation>,
    /// Job of that operation; an alignment names the job of its session.
    pub job_id: Option<Uuid>,
    /// Last failure since it was connected.
    pub last_error: Option<PolarAdjusterError>,
    /// Move caps above this many arcminutes need `confirmMoveCap`.
    pub move_cap_confirm_above_arcmin: f64,
    /// Adjusters to choose from.
    pub available: Vec<PolarAdjusterOption>,
}

/// A program that moves the axes of the mount base itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PolarControllerDto {
    /// Its name.
    pub name: String,
    /// Its motors can take a request.
    pub ready: bool,
    /// What it says about its state.
    pub detail: Option<String>,
}

/// Announce a controller for the adjuster kind `external`; also its sign of life.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PolarControllerRequest {
    /// Name for the user, 1 to 64 characters. It also tells one controller from another.
    pub name: String,
    /// The motors are connected and can take a request. Stays true while they move.
    pub ready: bool,
    /// State in a few words, up to 200 characters.
    #[serde(default)]
    pub detail: Option<String>,
    /// Both axes rest. Confirms a stop once an answer to this request has asked for it.
    #[serde(default)]
    pub stopped: bool,
}

/// A measured error that the controller has to correct.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PolarCorrectionRequest {
    /// Identifier for the answer.
    pub id: Uuid,
    /// Alignment session.
    pub session_id: Uuid,
    /// Signed azimuth error in arcminutes. Positive: the axis points too far east in the northern
    /// hemisphere and too far west in the southern one.
    pub azimuth_error_arcmin: f64,
    /// Signed altitude error in arcminutes. Positive: too high in the northern hemisphere, too low
    /// in the southern one.
    pub altitude_error_arcmin: f64,
    /// Total error that is good enough.
    pub tolerance_arcmin: f64,
    /// The mount is aligned to the north celestial pole.
    pub northern: bool,
    /// Measurement within the session.
    pub sample_index: u64,
    /// The request ends at this time even when the controller is alive.
    pub deadline: Timestamp,
}

/// What a controller has to do now. Answer to its requests and payload of
/// `polar.controllerRequest`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PolarControllerOrders {
    /// The error to correct, until it is answered or withdrawn.
    pub request: Option<PolarCorrectionRequest>,
    /// Stop both axes now and send `stopped: true` until this is false again.
    pub stop: bool,
    /// The active profile uses the kind `external`.
    pub selected: bool,
    /// Longest pause between two signs of life in seconds.
    pub heartbeat_s: f64,
    /// After this silence in seconds an open request ends and the controller counts as gone.
    pub silence_s: f64,
    /// Time to confirm a stop in seconds.
    pub stop_s: f64,
}

/// What a controller did with a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum PolarControllerOutcome {
    /// It moved, and the axes rest again.
    Moved,
    /// It saw no reason to move.
    Held,
    /// It cannot go on. The session continues without the motors.
    Failed,
}

/// Answer of a controller to a request. The axes rest when it is sent.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PolarControllerAnswer {
    /// The request that is answered.
    pub request_id: Uuid,
    /// What happened.
    pub outcome: PolarControllerOutcome,
    /// Azimuth move in arcminutes.
    #[serde(default)]
    pub azimuth_arcmin: Option<f64>,
    /// Altitude move in arcminutes.
    #[serde(default)]
    pub altitude_arcmin: Option<f64>,
    /// Explanation for the user, up to 200 characters.
    #[serde(default)]
    pub detail: Option<String>,
}

/// Configure the adjuster of the active profile.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PolarAdjusterConfigRequest {
    /// Adjuster. It cannot change while one is connected.
    pub kind: PolarAdjusterKind,
    /// Serial port, or `host` or `host:port`. It cannot change while the adjuster is connected.
    #[serde(default)]
    pub address: String,
    /// Alignment sessions use the motors. Absent leaves it as it is.
    #[serde(default)]
    pub automatic: Option<bool>,
    /// New settings. Absent keeps them, or takes the factory settings of another kind.
    #[serde(default)]
    pub settings: Option<PolarAdjusterSettings>,
    /// The platform can travel as far as the new move cap says.
    #[serde(default)]
    pub confirm_move_cap: bool,
}

/// An axis of the adjuster.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum PolarAdjusterAxis {
    /// Rotation about the vertical.
    Azimuth,
    /// Tilt of the mount axis.
    Altitude,
}

/// Move one axis.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PolarAdjusterMoveRequest {
    /// Axis to move.
    pub axis: PolarAdjusterAxis,
    /// Signed distance in arcminutes, at most `capabilities.maxMoveArcmin`.
    pub arcmin: f64,
}

/// Frames for a calibration of the axes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct PolarAdjusterCalibrateRequest {
    /// Exposure for each solve in seconds; 2 by default.
    pub exposure_s: Option<f64>,
    /// Camera binning override.
    pub binning: Option<u8>,
    /// Camera gain override.
    pub gain: Option<i32>,
    /// Camera offset override.
    pub offset: Option<i32>,
    /// AAPA: axis whose gear ratio is measured; absent measures both, one after the other. OAPA
    /// always calibrates both.
    pub axis: Option<PolarAdjusterAxis>,
    /// AAPA: motor steps of the calibration move, signed; 10000 by default.
    pub steps: Option<i32>,
}

/// What became of the motors in an alignment session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum PolarAdjusterOutcome {
    /// They take part in the adjustment from now on.
    Started,
    /// An axis moved.
    Moved,
    /// The measurement asked for no move.
    Held,
    /// The measurement could not be used.
    Skipped,
    /// A move or the adjuster failed.
    Failed,
    /// Somebody stopped the adjuster.
    Stopped,
    /// The alignment is confirmed and the axes rest.
    Finished,
}

/// Payload of a `polar.adjusterStep` event: what the motors did with a measurement.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PolarAdjusterStepEvent {
    /// Session identifier.
    pub session_id: Uuid,
    /// When it happened.
    pub at: Timestamp,
    /// Measurement the motors acted on; 0 outside of one.
    pub sample_index: u64,
    /// What happened.
    pub outcome: PolarAdjusterOutcome,
    /// Azimuth move in arcminutes, when known.
    pub azimuth_arcmin: Option<f64>,
    /// Altitude move in arcminutes, when known.
    pub altitude_arcmin: Option<f64>,
    /// The move only measured how the axes act on the error.
    pub probe: bool,
    /// Why, for everything but a move: `within-tolerance`, `no-useful-move`, `unstable`,
    /// `near-east-west`, or the reason of an error as in a problem document.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Values for the text of the reason.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub reason_args: BTreeMap<String, String>,
    /// English explanation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// The motors go on with the next measurement. False when the operator has to adjust by hand
    /// from now on; pausing and resuming the session tries the motors again.
    pub automatic: bool,
}
