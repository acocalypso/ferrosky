// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Published device snapshots, capabilities and statuses.

use ferrosky_core::coords::{Equatorial, PierSide, Site};
use ferrosky_core::error::ErrorReason;
use ferrosky_core::frame::SensorType;
use ferrosky_core::units::Angle;
use serde::{Deserialize, Serialize};
use std::time::Duration;

use crate::descriptor::DeviceDescriptor;

/// Snapshot published by an actor after each poll or command.
///
/// `capabilities` and `status` are `None` while disconnected. A failed sensor read also
/// clears the affected device's `status`.
#[derive(Clone, Debug)]
pub struct DeviceState<C, S> {
    /// Whether the driver is connected.
    pub connected: bool,
    /// The actor panicked; no further commands are served.
    pub faulted: bool,
    /// Message of the last error, cleared by the next successful poll.
    pub last_error: Option<String>,
    /// Stable reason of the last error, for a text in the reader's language.
    pub last_error_reason: Option<ErrorReason>,
    /// Identity of the device.
    pub device: DeviceDescriptor,
    /// Static capabilities, read once at connect.
    pub capabilities: Option<C>,
    /// Latest status.
    pub status: Option<S>,
}

/// Camera snapshot.
pub type CameraState = DeviceState<CameraCaps, CameraStatus>;
/// Mount snapshot.
pub type MountState = DeviceState<MountCaps, MountStatus>;
/// Focuser snapshot.
pub type FocuserState = DeviceState<FocuserCaps, FocuserStatus>;
/// Filter wheel snapshot.
pub type FilterWheelState = DeviceState<FilterWheelCaps, FilterWheelStatus>;

/// A settable integer range (gain, offset, USB limit).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RangeCaps {
    /// Whether the value can be set.
    pub can_set: bool,
    /// Minimum.
    pub min: i32,
    /// Maximum.
    pub max: i32,
    /// Default.
    pub default: i32,
    /// Named presets (gain).
    pub presets: Vec<String>,
}

/// Static camera capabilities.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CameraCaps {
    /// Sensor width in pixels (unbinned).
    pub width: u32,
    /// Sensor height in pixels (unbinned).
    pub height: u32,
    /// Pixel size in micrometres.
    pub pixel_size_um: f64,
    /// ADC bit depth.
    pub bit_depth: u8,
    /// Sensor colour type.
    pub sensor_type: SensorType,
    /// Bayer pattern offset.
    pub bayer_offset: (u8, u8),
    /// Maximum binning.
    pub max_bin: u8,
    /// Supported binning factors.
    pub binning_modes: Vec<u8>,
    /// Has a mechanical shutter.
    pub has_shutter: bool,
    /// Cooler set point can be changed.
    pub can_set_temperature: bool,
    /// Has a dew heater.
    pub has_dew_heater: bool,
    /// Gain range.
    pub gain: RangeCaps,
    /// Offset range.
    pub offset: RangeCaps,
    /// USB limit range.
    pub usb_limit: RangeCaps,
    /// Readout mode names (index = mode number).
    pub readout_modes: Vec<String>,
    /// Shortest exposure in seconds.
    pub exposure_min_s: f64,
    /// Longest exposure in seconds.
    pub exposure_max_s: f64,
    /// Electrons per ADU.
    pub electrons_per_adu: f64,
    /// Supports sub-frames.
    pub can_subframe: bool,
    /// Supports ST4 pulse guiding.
    pub can_pulse_guide: bool,
    /// Sensor model name.
    pub sensor_name: String,
}

impl Default for CameraCaps {
    fn default() -> Self {
        Self {
            width: 0,
            height: 0,
            pixel_size_um: 0.0,
            bit_depth: 16,
            sensor_type: SensorType::Monochrome,
            bayer_offset: (0, 0),
            max_bin: 1,
            binning_modes: vec![1],
            has_shutter: false,
            can_set_temperature: false,
            has_dew_heater: false,
            gain: RangeCaps::default(),
            offset: RangeCaps::default(),
            usb_limit: RangeCaps::default(),
            readout_modes: Vec::new(),
            exposure_min_s: 0.0,
            exposure_max_s: 3600.0,
            electrons_per_adu: 1.0,
            can_subframe: false,
            can_pulse_guide: false,
            sensor_name: String::new(),
        }
    }
}

/// Camera activity.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CameraActivity {
    /// Nothing running.
    #[default]
    Idle,
    /// Integrating.
    Exposing,
    /// Reading out / downloading the frame.
    Reading,
    /// The driver reported an error state.
    Error,
}

/// Progress of the running exposure.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExposureProgress {
    /// Start of integration.
    pub started_at: jiff::Timestamp,
    /// Requested duration.
    pub duration: Duration,
    /// Expected end of integration.
    pub ends_at: jiff::Timestamp,
}

/// Cooling or warming ramp.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TemperatureRamp {
    /// A ramp is running.
    pub active: bool,
    /// Final set point.
    pub target_c: Option<f64>,
    /// Expected end of the ramp.
    pub ends_at: Option<jiff::Timestamp>,
}

/// Camera status. `state` (while exposing), `exposure` and `temperature_ramp` are owned by
/// the actor; drivers report them as default (`Idle`, `None`, inactive).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CameraStatus {
    /// Current activity.
    pub state: CameraActivity,
    /// Sensor temperature.
    pub temperature_c: Option<f64>,
    /// Cooler enabled.
    pub cooler_on: bool,
    /// Cooler power in percent.
    pub cooler_power_pct: Option<f64>,
    /// Set point.
    pub target_temperature_c: Option<f64>,
    /// Sensor is within tolerance of the set point.
    pub at_target_temperature: bool,
    /// Active ramp (actor-owned).
    pub temperature_ramp: TemperatureRamp,
    /// Current gain.
    pub gain: Option<i32>,
    /// Current offset.
    pub offset: Option<i32>,
    /// Current USB limit.
    pub usb_limit: Option<i32>,
    /// Current binning.
    pub binning: u8,
    /// Current readout mode index.
    pub readout_mode: Option<u32>,
    /// Dew heater state.
    pub dew_heater_on: bool,
    /// Battery level.
    pub battery_pct: Option<f64>,
    /// Running exposure (actor-owned).
    pub exposure: Option<ExposureProgress>,
}

/// Tracking mode.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum TrackingMode {
    /// Sidereal rate.
    Sidereal,
    /// Lunar rate.
    Lunar,
    /// Solar rate.
    Solar,
    /// King rate.
    King,
    /// Not tracking.
    Stopped,
}

/// Sidereal seconds in one SI second.
pub const SIDEREAL_SECONDS_PER_SECOND: f64 = 1.002_737_915_528_38;

/// Arcseconds of right ascension per SI second in one ASCOM `RightAscensionRate` unit (a second
/// of right ascension per sidereal second).
pub const ASCOM_RA_RATE_ARCSEC: f64 = 15.0 * SIDEREAL_SECONDS_PER_SECOND;

/// A tracking rate on top of the sidereal rate, for comets and asteroids.
///
/// Both rates are the change of the coordinate itself in arcseconds per SI second. The RA rate
/// is positive with RA increasing and is not multiplied by the cosine of the declination.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct TrackingOffset {
    /// Change of right ascension, arcseconds per second.
    pub ra_arcsec_per_s: f64,
    /// Change of declination, arcseconds per second (north positive).
    pub dec_arcsec_per_s: f64,
}

impl TrackingOffset {
    /// The offset, or `None` when both rates are zero within the noise of a device read-back.
    #[must_use]
    pub fn new(ra_arcsec_per_s: f64, dec_arcsec_per_s: f64) -> Option<Self> {
        let moving = |rate: f64| rate.abs() > 1e-6;
        (moving(ra_arcsec_per_s) || moving(dec_arcsec_per_s)).then_some(Self {
            ra_arcsec_per_s,
            dec_arcsec_per_s,
        })
    }
}

/// Mount geometry.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum AlignmentMode {
    /// Alt-az fork.
    AltAz,
    /// Polar (fork) equatorial.
    Polar,
    /// German equatorial.
    GermanPolar,
}

/// Coordinate system the mount reports in.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum EquatorialSystem {
    /// Unknown / local topocentric.
    Other,
    /// Epoch of date.
    JNow,
    /// J2000.
    J2000,
    /// J2050.
    J2050,
    /// B1950.
    B1950,
}

/// Rate range of a mount axis in degrees per second.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct AxisRate {
    /// Minimum rate.
    pub min_deg_s: f64,
    /// Maximum rate.
    pub max_deg_s: f64,
}

/// Static mount capabilities.
#[derive(Clone, Debug, PartialEq)]
pub struct MountCaps {
    /// Can slew to equatorial coordinates.
    pub can_slew: bool,
    /// Can slew to alt-az.
    pub can_slew_alt_az: bool,
    /// Can sync.
    pub can_sync: bool,
    /// Can park.
    pub can_park: bool,
    /// Can unpark.
    pub can_unpark: bool,
    /// Can set the park position.
    pub can_set_park: bool,
    /// Can find home.
    pub can_find_home: bool,
    /// Can pulse guide.
    pub can_pulse_guide: bool,
    /// Can set the pier side (flip).
    pub can_set_pier_side: bool,
    /// Tracking can be switched.
    pub can_set_tracking: bool,
    /// Can track at a rate offset from sidereal.
    pub can_set_tracking_offset: bool,
    /// Primary axis can be moved at a rate.
    pub can_move_primary_axis: bool,
    /// Secondary axis can be moved at a rate.
    pub can_move_secondary_axis: bool,
    /// Primary axis rate ranges.
    pub axis_rates: Vec<AxisRate>,
    /// Supported tracking modes.
    pub tracking_modes: Vec<TrackingMode>,
    /// Mount geometry.
    pub alignment_mode: AlignmentMode,
    /// Coordinate system of reported coordinates.
    pub equatorial_system: EquatorialSystem,
}

impl Default for MountCaps {
    fn default() -> Self {
        Self {
            can_slew: true,
            can_slew_alt_az: false,
            can_sync: true,
            can_park: false,
            can_unpark: false,
            can_set_park: false,
            can_find_home: false,
            can_pulse_guide: false,
            can_set_pier_side: false,
            can_set_tracking: true,
            can_set_tracking_offset: false,
            can_move_primary_axis: false,
            can_move_secondary_axis: false,
            axis_rates: Vec::new(),
            tracking_modes: vec![TrackingMode::Sidereal, TrackingMode::Stopped],
            alignment_mode: AlignmentMode::GermanPolar,
            equatorial_system: EquatorialSystem::JNow,
        }
    }
}

/// Mount status. `coordinates_j2000` is computed by the actor from `coordinates`; whatever a
/// driver puts there is overwritten.
#[derive(Clone, Debug, PartialEq)]
pub struct MountStatus {
    /// The mount knows where it points. A mount without encoders or a home sensor may not until
    /// the first sync; the coordinates, altitude, azimuth and hour angle are NaN then. Use
    /// [`Self::pointing`] to read the position.
    pub pointing_known: bool,
    /// Coordinates in the device's own epoch.
    pub coordinates: Equatorial,
    /// The same position in J2000 (actor-computed).
    pub coordinates_j2000: Equatorial,
    /// Altitude.
    pub alt: Angle,
    /// Azimuth.
    pub az: Angle,
    /// Local sidereal time.
    pub sidereal_time: Angle,
    /// Hour angle.
    pub hour_angle: Angle,
    /// Pier side.
    pub pier_side: PierSide,
    /// Slewing.
    pub slewing: bool,
    /// Tracking.
    pub tracking: bool,
    /// Tracking mode.
    pub tracking_mode: TrackingMode,
    /// Rate offset from sidereal that is active now.
    pub tracking_offset: Option<TrackingOffset>,
    /// At the park position.
    pub at_park: bool,
    /// At home.
    pub at_home: bool,
    /// Pulse guiding.
    pub pulse_guiding: bool,
    /// Seconds until the meridian.
    pub time_to_meridian_s: Option<f64>,
    /// Seconds until a flip is needed.
    pub time_to_flip_s: Option<f64>,
    /// Site known to the mount.
    pub site: Option<Site>,
    /// Mount clock.
    pub utc: Option<jiff::Timestamp>,
    /// Mount clock minus the daemon clock in seconds when the status was read (actor-computed).
    pub clock_offset_s: Option<f64>,
    /// Guide rate RA (sidereal multiples).
    pub guide_rate_ra_sidereal: Option<f64>,
    /// Guide rate Dec (sidereal multiples).
    pub guide_rate_dec_sidereal: Option<f64>,
}

impl MountStatus {
    /// Position in J2000, when the mount knows it.
    #[must_use]
    pub fn pointing(&self) -> Option<Equatorial> {
        let position = self.coordinates_j2000;
        (self.pointing_known && position.ra.deg().is_finite() && position.dec.deg().is_finite())
            .then_some(position)
    }

    /// Mark the position as unknown: no reader can mistake a leftover value for a direction.
    #[must_use]
    pub fn without_pointing(self) -> Self {
        let unknown = Angle::from_rad(f64::NAN);
        let nowhere = |epoch| Equatorial {
            ra: unknown,
            dec: unknown,
            epoch,
        };
        Self {
            pointing_known: false,
            coordinates: nowhere(self.coordinates.epoch),
            coordinates_j2000: nowhere(ferrosky_core::coords::Epoch::J2000),
            alt: unknown,
            az: unknown,
            hour_angle: unknown,
            time_to_meridian_s: None,
            time_to_flip_s: None,
            ..self
        }
    }
}

/// Static focuser capabilities.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FocuserCaps {
    /// Absolute positioning (relative-only focusers are emulated by drivers).
    pub absolute: bool,
    /// Maximum position (positions are `0..=max_step`).
    pub max_step: i32,
    /// Largest single move.
    pub max_increment: i32,
    /// Step size in micrometres.
    pub step_size_um: Option<f64>,
    /// Reports temperature.
    pub has_temperature: bool,
    /// Supports temperature compensation.
    pub can_temperature_compensate: bool,
}

/// Focuser status.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FocuserStatus {
    /// Position in steps.
    pub position: i32,
    /// Moving.
    pub moving: bool,
    /// Temperature.
    pub temperature_c: Option<f64>,
    /// Temperature compensation enabled.
    pub temperature_compensation: bool,
}

/// Static filter wheel capabilities.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FilterWheelCaps {
    /// Slot names as reported by the wheel (index = slot).
    pub names: Vec<String>,
    /// Focus offsets as reported by the wheel (may be empty).
    pub focus_offsets: Vec<i32>,
}

/// Filter wheel status.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FilterWheelStatus {
    /// Current slot, `None` while moving.
    pub slot: Option<u16>,
    /// Name of the current slot.
    pub filter_name: Option<String>,
    /// Moving.
    pub moving: bool,
}

/// Rotator snapshot.
pub type RotatorState = DeviceState<RotatorCaps, RotatorStatus>;
/// Dome snapshot.
pub type DomeState = DeviceState<DomeCaps, DomeStatus>;
/// Flat device snapshot.
pub type FlatDeviceState = DeviceState<FlatDeviceCaps, FlatDeviceStatus>;
/// Switch snapshot.
pub type SwitchState = DeviceState<SwitchCaps, SwitchStatus>;
/// Weather snapshot.
pub type WeatherState = DeviceState<WeatherCaps, WeatherStatus>;
/// Safety monitor snapshot.
pub type SafetyMonitorState = DeviceState<SafetyMonitorCaps, SafetyMonitorStatus>;

/// Static rotator capabilities.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RotatorCaps {
    /// Can move to a logical angle.
    pub can_move: bool,
    /// Can move to a mechanical angle.
    pub can_move_mechanical: bool,
    /// Can sync the logical angle.
    pub can_sync: bool,
    /// Can stop motion.
    pub can_halt: bool,
    /// Can reverse the direction of rotation.
    pub can_reverse: bool,
}

/// Current rotator state.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RotatorStatus {
    /// Logical angle in degrees.
    pub position_deg: f64,
    /// Mechanical angle in degrees, when exposed.
    pub mechanical_position_deg: Option<f64>,
    /// Logical target angle in degrees, when exposed.
    pub target_position_deg: Option<f64>,
    /// Motion is active.
    pub moving: bool,
    /// Rotator direction is reversed, when exposed.
    pub reversed: Option<bool>,
}

/// Static dome capabilities.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DomeCaps {
    /// Can open and close the shutter.
    pub can_set_shutter: bool,
    /// Can slew to an azimuth.
    pub can_slew: bool,
    /// Can sync the azimuth.
    pub can_sync: bool,
    /// Can park.
    pub can_park: bool,
    /// Can find home.
    pub can_find_home: bool,
    /// Can halt motion.
    pub can_halt: bool,
    /// Parking closes the shutter: a roll-off roof has nothing else to park.
    pub park_closes_shutter: bool,
}

impl DomeCaps {
    /// A dome that parks but neither turns nor has a home position. Only its shutter or roof can
    /// move, so parking may close it.
    #[must_use]
    pub const fn parks_only_the_shutter(&self) -> bool {
        self.can_park && !self.can_slew && !self.can_find_home
    }
}

/// Dome shutter position or motion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShutterState {
    /// Fully open.
    Open,
    /// Fully closed.
    Closed,
    /// Opening in progress.
    Opening,
    /// Closing in progress.
    Closing,
    /// The driver reported a shutter error.
    Error,
}

/// Current dome state.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DomeStatus {
    /// Current azimuth in degrees, when exposed.
    pub azimuth_deg: Option<f64>,
    /// Shutter position, when exposed.
    pub shutter: Option<ShutterState>,
    /// Azimuth, park or home motion is active.
    pub slewing: bool,
    /// Dome is parked, when exposed.
    pub at_park: Option<bool>,
    /// Dome is at its home position, when exposed.
    pub at_home: Option<bool>,
}

/// Independent cover and calibrator capabilities.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FlatDeviceCaps {
    /// Can open and close a cover.
    pub can_set_cover: bool,
    /// Can interrupt cover movement.
    pub can_halt_cover: bool,
    /// Can switch the calibrator on and off.
    pub can_set_light: bool,
    /// Highest configurable brightness. Absent when brightness is fixed or unavailable.
    pub max_brightness: Option<u32>,
}

/// Flat device cover position or motion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoverState {
    /// Fully open.
    Open,
    /// Fully closed.
    Closed,
    /// Motion in progress.
    Moving,
    /// The position is unknown.
    Unknown,
    /// The driver reported a cover error.
    Error,
}

/// Flat illuminator state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CalibratorState {
    /// Light is off.
    Off,
    /// Illumination is stabilizing or switching off.
    NotReady,
    /// Illumination is ready.
    Ready,
    /// The state is unknown.
    Unknown,
    /// The driver reported a calibrator error.
    Error,
}

/// Current flat device state. Absent fields indicate unavailable components or readings.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FlatDeviceStatus {
    /// Cover position.
    pub cover: Option<CoverState>,
    /// Calibrator state.
    pub calibrator: Option<CalibratorState>,
    /// Reported brightness in the driver's integer scale.
    pub brightness: Option<u32>,
}

/// Static switch capabilities. Per-channel capabilities are included in the status.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SwitchCaps;

/// A switch channel's stable identity, constraints and current value.
#[derive(Clone, Debug, PartialEq)]
pub struct SwitchChannel {
    /// Stable channel ID within this device.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Description supplied by the driver.
    pub description: String,
    /// Current value.
    pub value: f64,
    /// Smallest accepted value.
    pub min: f64,
    /// Largest accepted value.
    pub max: f64,
    /// Advertised increment, if known.
    pub step: Option<f64>,
    /// Unit label, if applicable.
    pub unit: Option<String>,
    /// Whether this channel accepts writes.
    pub writable: bool,
}

/// Current switch states and per-channel capabilities.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SwitchStatus {
    /// All channels supported by this device.
    pub channels: Vec<SwitchChannel>,
}

/// Measurable observing conditions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WeatherSensor {
    /// Percentage of sky obscured by clouds.
    CloudCover,
    /// Dew point temperature.
    DewPoint,
    /// Relative humidity.
    Humidity,
    /// Atmospheric pressure.
    Pressure,
    /// Precipitation rate.
    RainRate,
    /// Sky illuminance.
    SkyBrightness,
    /// Sky quality.
    SkyQuality,
    /// Sky temperature.
    SkyTemperature,
    /// Full width at half maximum of a star image.
    StarFwhm,
    /// Ambient temperature.
    Temperature,
    /// Direction from which the wind blows.
    WindDirection,
    /// Peak wind speed.
    WindGust,
    /// Mean wind speed.
    WindSpeed,
}

/// Units used for observing condition measurements.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WeatherUnit {
    /// Percent.
    Percent,
    /// Degrees Celsius.
    Celsius,
    /// Hectopascals.
    Hectopascal,
    /// Millimeters per hour.
    MillimeterPerHour,
    /// Lux.
    Lux,
    /// Magnitudes per square arcsecond.
    MagnitudePerSquareArcsecond,
    /// Arcseconds.
    Arcsecond,
    /// Degrees.
    Degree,
    /// Meters per second.
    MeterPerSecond,
}

impl WeatherSensor {
    /// Standard unit for this sensor.
    #[must_use]
    pub const fn unit(self) -> WeatherUnit {
        match self {
            Self::CloudCover | Self::Humidity => WeatherUnit::Percent,
            Self::DewPoint | Self::SkyTemperature | Self::Temperature => WeatherUnit::Celsius,
            Self::Pressure => WeatherUnit::Hectopascal,
            Self::RainRate => WeatherUnit::MillimeterPerHour,
            Self::SkyBrightness => WeatherUnit::Lux,
            Self::SkyQuality => WeatherUnit::MagnitudePerSquareArcsecond,
            Self::StarFwhm => WeatherUnit::Arcsecond,
            Self::WindDirection => WeatherUnit::Degree,
            Self::WindGust | Self::WindSpeed => WeatherUnit::MeterPerSecond,
        }
    }
}

/// Static weather capabilities.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WeatherCaps {
    /// Sensors supported by the driver.
    pub sensors: Vec<WeatherSensor>,
}

/// One reported weather measurement.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WeatherReading {
    /// Sensor that supplied the value.
    pub sensor: WeatherSensor,
    /// Latest value, absent when unavailable or unknown.
    pub value: Option<f64>,
    /// Unit of this measurement.
    pub unit: WeatherUnit,
}

impl WeatherReading {
    /// Create a measurement in the standard unit for its sensor.
    #[must_use]
    pub const fn new(sensor: WeatherSensor, value: Option<f64>) -> Self {
        Self {
            sensor,
            value,
            unit: sensor.unit(),
        }
    }
}

/// Current weather measurements.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WeatherStatus {
    /// Readings with their units.
    pub readings: Vec<WeatherReading>,
}

/// Static safety monitor capabilities.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SafetyMonitorCaps;

/// Current safety indication.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SafetyMonitorStatus {
    /// Whether conditions are safe. Unknown conditions have no safety indication.
    pub safe: Option<bool>,
}
