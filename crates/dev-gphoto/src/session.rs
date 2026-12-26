// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025 Nico Trost <nico.trost57@gmail.com> and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyCamera/GPCamera.cs

//! One opened camera on its device thread: settings, timed and bulb exposures, file handling.

use std::thread::sleep;
use std::time::{Duration, Instant};

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};

use crate::control::Control;
use crate::io::{CameraEvent, CameraFile, CameraIo, GpError, GpResult};
use crate::settings::{self, FORMAT, ISO, MODE, RAW_TOKENS, SERIAL, SHUTTER_SPEED, TEMPERATURE};
use crate::specs;

/// Longer exposures need bulb.
const LONGEST_TIMED_S: f64 = 30.0;
/// Shorter exposures cannot be timed by hand.
const SHORTEST_BULB_S: f64 = 1.0;
/// Upper limit reported for bulb, which has none of its own.
const LONGEST_BULB_S: f64 = 86_400.0;
const RELEASE_TRIES: u32 = 5;
const BUSY_TRIES: u32 = 10;
const EOS_RELEASE: &str = "eosremoterelease";
/// Releases without focusing first.
const EOS_IMMEDIATE: &str = "Immediate";
const EOS_PRESS_VALUES: [&str; 3] = [EOS_IMMEDIATE, "Press Full", "Press Full MF"];
const EOS_RELEASE_VALUES: [&str; 2] = ["Release", "Release Full"];
const MODE_ADVICE: &str = "the camera must be in manual (M) or bulb (B) mode; turn the mode dial";
const BULB_ADVICE: &str = "exposures longer than 30 s need bulb: turn the mode dial of the camera \
    to B, or select BULB as the shutter speed in mode M if the dial has no B";

/// Waiting times, shortened in tests.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Timing {
    /// Between two attempts while the camera is busy.
    pub(crate) retry: Duration,
    /// One wait for an event.
    pub(crate) event: Duration,
    /// For the image of an aborted bulb exposure.
    pub(crate) aborted_file: Duration,
    /// For that image while disconnecting.
    pub(crate) closing_file: Duration,
    /// For the image beyond the exposure time, which the camera may spend on a dark frame.
    pub(crate) file: Duration,
    /// For the JPEG file beside a RAW file.
    pub(crate) companion: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            retry: Duration::from_millis(200),
            event: Duration::from_millis(200),
            aborted_file: Duration::from_secs(20),
            closing_file: Duration::from_secs(5),
            file: Duration::from_secs(100),
            companion: Duration::from_secs(2),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Maker {
    Canon,
    Nikon,
    Other,
}

impl Maker {
    fn of(model: &str) -> Self {
        let model = model.to_ascii_lowercase();
        if model.contains("canon") {
            Self::Canon
        } else if model.contains("nikon") {
            Self::Nikon
        } else {
            Self::Other
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BulbControl {
    EosRemoteRelease,
    Toggle,
}

/// How an exposure will be taken.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Plan {
    /// The camera times it; the duration is that of the selected shutter speed.
    Timed(Duration),
    /// The driver opens and closes the shutter.
    Bulb(Duration),
}

/// Exposure mode of the camera.
#[derive(Clone, Copy, Debug)]
struct Mode {
    manual: bool,
    /// The mode dial or its setting says bulb.
    bulb_dial: bool,
    /// The shutter speed says bulb.
    bulb_speed: bool,
}

impl Mode {
    fn bulb(self) -> bool {
        self.bulb_dial || self.bulb_speed
    }
}

/// Readings of the camera.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Readings {
    pub(crate) iso: Option<i32>,
    pub(crate) battery_pct: Option<f64>,
    pub(crate) temperature_c: Option<f64>,
}

/// An opened and prepared camera.
pub(crate) struct Session {
    io: Box<dyn CameraIo>,
    maker: Maker,
    timing: Timing,
    iso_property: &'static str,
    isos: Vec<(String, i32)>,
    speed_property: &'static str,
    speeds: Vec<(String, f64)>,
    bulb_speed: Option<(&'static str, String)>,
    /// Bulb is a shutter speed of this body and not a position of its mode dial.
    bulb_by_speed: bool,
    eos_press: Vec<&'static str>,
    eos_release: Vec<&'static str>,
    /// The camera lists [`EOS_IMMEDIATE`].
    eos_immediate: bool,
    temperature_property: Option<&'static str>,
    format: String,
    serial: Option<String>,
    size: Option<(u32, u32)>,
    /// Settings to write back, in order of change.
    restore: Vec<(&'static str, String)>,
    shutter: Option<BulbControl>,
    lost: bool,
    /// JPEG files the camera wrote beside the RAW file.
    companions: Vec<CameraFile>,
}

impl Session {
    /// Prepare a freshly opened camera for RAW exposures.
    pub(crate) fn new(io: Box<dyn CameraIo>, model: &str, timing: Timing) -> DeviceResult<Self> {
        let mut session = Self {
            io,
            maker: Maker::of(model),
            timing,
            iso_property: ISO[0],
            isos: Vec::new(),
            speed_property: SHUTTER_SPEED[0],
            speeds: Vec::new(),
            bulb_speed: None,
            bulb_by_speed: specs::has_bulb_as_speed(model),
            eos_press: Vec::new(),
            eos_release: Vec::new(),
            eos_immediate: false,
            temperature_property: None,
            format: String::new(),
            serial: None,
            size: None,
            restore: Vec::new(),
            shutter: None,
            lost: false,
            companions: Vec::new(),
        };
        session.require_mode()?;
        session.load_isos();
        session.load_speeds();
        session.load_release_values();
        session.select_capture_target();
        session.select_raw_format()?;
        session.serial = SERIAL.iter().find_map(|name| session.text(name));
        session.temperature_property = TEMPERATURE
            .into_iter()
            .find(|name| session.number(name).is_some());
        session.size = session.find_size(model);
        Ok(session)
    }

    fn text(&mut self, name: &str) -> Option<String> {
        let text = self.io.get(name).ok()?.trim().to_owned();
        (!text.is_empty()).then_some(text)
    }

    fn number(&mut self, name: &str) -> Option<f64> {
        self.text(name)?
            .parse()
            .ok()
            .filter(|value: &f64| value.is_finite())
    }

    /// Write a setting; a busy camera gets some time.
    fn set(&mut self, name: &str, value: &str) -> GpResult<()> {
        let mut result = self.io.set(name, value);
        for _ in 1..BUSY_TRIES {
            if result != Err(GpError::BUSY) {
                break;
            }
            sleep(self.timing.retry);
            result = self.io.set(name, value);
        }
        result
    }

    // --- mode, ISO and shutter speed ---

    fn mode(&mut self) -> Mode {
        let modes: Vec<String> = MODE.iter().filter_map(|name| self.text(name)).collect();
        let mode = Mode {
            manual: modes.iter().any(|mode| settings::is_manual_mode(mode)),
            bulb_dial: modes.iter().any(|mode| settings::is_bulb_mode(mode)),
            bulb_speed: SHUTTER_SPEED.iter().any(|name| {
                self.text(name)
                    .is_some_and(|speed| settings::is_bulb_speed(&speed))
            }),
        };
        self.bulb_by_speed |= mode.manual && mode.bulb_speed && !mode.bulb_dial;
        mode
    }

    fn require_mode(&mut self) -> DeviceResult<Mode> {
        let mode = self.mode();
        if mode.manual || mode.bulb() {
            Ok(mode)
        } else {
            Err(DeviceError::new(ErrorKind::Conflict, MODE_ADVICE)
                .with_reason("camera-mode-not-manual"))
        }
    }

    fn load_isos(&mut self) {
        for property in ISO {
            let Ok(choices) = self.io.choices(property) else {
                continue;
            };
            self.iso_property = property;
            self.isos = choices
                .into_iter()
                .filter_map(|label| settings::parse_iso(&label).map(|iso| (label, iso)))
                .collect();
            break;
        }
        if self.isos.is_empty() {
            tracing::warn!("the camera offers no ISO values");
        }
    }

    /// Selectable ISO values in ascending order.
    pub(crate) fn iso_values(&self) -> Vec<i32> {
        let mut values: Vec<i32> = self.isos.iter().map(|(_, iso)| *iso).collect();
        values.sort_unstable();
        values.dedup();
        values
    }

    /// Select an ISO value and return what the camera then reports.
    pub(crate) fn set_iso(&mut self, iso: i32) -> DeviceResult<Option<i32>> {
        self.require_mode()?;
        let Some((label, _)) = self.isos.iter().find(|(_, value)| *value == iso).cloned() else {
            let values: Vec<String> = self.iso_values().iter().map(ToString::to_string).collect();
            return Err(DeviceError::invalid(format!(
                "ISO {iso} is not available; the camera offers {}",
                values.join(", ")
            )));
        };
        self.set(self.iso_property, &label)
            .map_err(|error| error.during("set the ISO"))?;
        let actual = self.iso().ok().flatten();
        if actual.is_some_and(|actual| actual != iso) {
            tracing::warn!(
                iso,
                ?actual,
                "the camera did not take the ISO; check Auto ISO"
            );
        }
        Ok(actual)
    }

    /// The selected ISO; `None` for `Auto`.
    fn iso(&mut self) -> GpResult<Option<i32>> {
        let label = self.io.get(self.iso_property)?;
        Ok(settings::parse_iso(&label))
    }

    fn load_speeds(&mut self) {
        self.speeds.clear();
        self.bulb_speed = None;
        self.speed_property = SHUTTER_SPEED[0];
        for property in SHUTTER_SPEED {
            let Ok(choices) = self.io.choices(property) else {
                continue;
            };
            for label in choices {
                if settings::is_bulb_speed(&label) {
                    self.bulb_speed.get_or_insert((property, label));
                } else if let Some(seconds) = settings::parse_shutter_speed(&label) {
                    self.speeds.push((label, seconds));
                }
            }
            if !self.speeds.is_empty() {
                self.speed_property = property;
                return;
            }
        }
        tracing::warn!("the camera offers no shutter speeds");
    }

    /// Keep the release values the camera knows. They are read now, so that nothing delays
    /// closing the shutter.
    fn load_release_values(&mut self) {
        let offered = self.io.choices(EOS_RELEASE).unwrap_or_default();
        let known = |values: &[&'static str]| -> Vec<&'static str> {
            let listed: Vec<_> = values
                .iter()
                .copied()
                .filter(|value| offered.iter().any(|offer| offer == value))
                .collect();
            if listed.is_empty() {
                values.to_vec()
            } else {
                listed
            }
        };
        self.eos_press = known(&EOS_PRESS_VALUES);
        self.eos_immediate = offered.iter().any(|offer| offer == EOS_IMMEDIATE);
        self.eos_release = known(&EOS_RELEASE_VALUES);
    }

    /// Shortest and longest exposure in seconds.
    pub(crate) fn exposure_range(&mut self) -> (f64, f64) {
        let bulb = self.bulb_speed.is_some()
            || self.mode().bulb()
            || self.io.get("bulb").is_ok()
            || self.io.get(EOS_RELEASE).is_ok();
        let speeds = self.speeds.iter().map(|(_, seconds)| *seconds);
        let shortest = speeds.clone().reduce(f64::min).unwrap_or(0.0);
        let longest = if bulb {
            LONGEST_BULB_S
        } else {
            speeds.reduce(f64::max).unwrap_or(LONGEST_TIMED_S)
        };
        (shortest, longest)
    }

    // --- storage and format ---

    /// Change a setting for the time of the connection.
    fn change(&mut self, name: &'static str, value: &str) -> GpResult<()> {
        let before = self.text(name);
        if before.as_deref() == Some(value.trim()) {
            return Ok(());
        }
        self.set(name, value)?;
        if let Some(before) = before {
            self.restore.push((name, before));
        }
        Ok(())
    }

    /// Nikon: hand images over directly instead of storing them on the card.
    fn select_capture_target(&mut self) {
        if self.maker != Maker::Nikon {
            return;
        }
        let Ok(targets) = self.io.choices("capturetarget") else {
            return;
        };
        if let Some(target) = targets.iter().find(|t| settings::is_memory_target(t))
            && let Err(error) = self.change("capturetarget", target)
        {
            tracing::warn!(%error, target, "cannot select the camera memory for images");
        }
    }

    fn select_raw_format(&mut self) -> DeviceResult<()> {
        for property in FORMAT {
            if self.try_raw_format(property) {
                tracing::info!(property, format = %self.format, "RAW format selected");
                return Ok(());
            }
        }
        Err(DeviceError::new(
            ErrorKind::NotSupported,
            "the camera could not be switched to a RAW image format",
        )
        .with_reason("camera-raw-format-unavailable"))
    }

    fn try_raw_format(&mut self, property: &'static str) -> bool {
        let candidates = match self.io.choices(property) {
            // The labels differ by model and firmware, so the camera's own list decides.
            Ok(formats) => settings::select_raw_format(&formats)
                .cloned()
                .into_iter()
                .collect(),
            Err(_) if self.io.get(property).is_ok() => {
                RAW_TOKENS.iter().map(ToString::to_string).collect()
            }
            Err(_) => Vec::new(),
        };
        for format in candidates {
            match self.change(property, &format) {
                Ok(()) => {
                    self.format = format;
                    return true;
                }
                Err(error) => tracing::debug!(%error, property, format, "RAW format refused"),
            }
        }
        false
    }

    pub(crate) fn format(&self) -> &str {
        &self.format
    }

    pub(crate) fn serial(&self) -> Option<&str> {
        self.serial.as_deref()
    }

    fn find_size(&mut self, model: &str) -> Option<(u32, u32)> {
        self.text("imagesize")
            .and_then(|size| settings::parse_image_size(&size))
            .or_else(|| settings::parse_focus_size(&self.text("focusinfo")?))
            .or_else(|| specs::lookup(model).map(|specs| (specs.width, specs.height)))
    }

    /// Image size from the camera or the model table.
    pub(crate) fn size(&self) -> Option<(u32, u32)> {
        self.size
    }

    // --- readings ---

    /// Read ISO, and battery and temperature when `all`.
    pub(crate) fn read(&mut self, readings: &mut Readings, all: bool) -> GpResult<()> {
        let result = if self.isos.is_empty() {
            self.io.get("batterylevel").map(|_| None)
        } else {
            self.iso()
        };
        match result {
            Ok(iso) => readings.iso = iso,
            Err(error) if error.is_transport() => {
                self.lost = true;
                return Err(error);
            }
            Err(error) => tracing::debug!(%error, "cannot read the ISO"),
        }
        self.lost = false;
        if all {
            readings.battery_pct = self
                .text("batterylevel")
                .and_then(|level| settings::parse_battery(&level));
            readings.temperature_c = self.temperature_property.and_then(|name| self.number(name));
        }
        Ok(())
    }

    // --- exposure ---

    /// Check the mode and set the shutter speed for an exposure.
    pub(crate) fn prepare(&mut self, duration: Duration) -> DeviceResult<Plan> {
        let seconds = duration.as_secs_f64();
        let mode = self.require_mode()?;
        if mode.bulb() && seconds < SHORTEST_BULB_S {
            // A timed picture in bulb would wait for a release that never comes.
            self.load_speeds();
            let selected = self.set_speed(seconds)?;
            if !self.has_left_bulb() {
                return Err(DeviceError::new(
                    ErrorKind::Conflict,
                    "the camera is in bulb mode; exposures shorter than 1 s need mode M",
                )
                .with_reason("camera-mode-not-manual"));
            }
            return Ok(Plan::Timed(selected));
        }
        if seconds > LONGEST_TIMED_S && !mode.bulb() {
            // Canon bodies with bulb on the mode dial accept it as a shutter speed, too, but then
            // expose for 30 s only.
            if self.maker == Maker::Canon && !self.bulb_by_speed {
                return Err(DeviceError::new(ErrorKind::Conflict, BULB_ADVICE)
                    .with_reason("camera-needs-bulb"));
            }
            self.select_bulb_speed()?;
        }
        if seconds > LONGEST_TIMED_S || (mode.bulb() && seconds >= SHORTEST_BULB_S) {
            Ok(Plan::Bulb(duration))
        } else {
            self.set_speed(seconds).map(Plan::Timed)
        }
    }

    fn has_left_bulb(&mut self) -> bool {
        for attempt in 0..3 {
            if attempt > 0 {
                sleep(self.timing.retry);
            }
            if !self.mode().bulb() {
                return true;
            }
        }
        false
    }

    fn select_bulb_speed(&mut self) -> DeviceResult<()> {
        if self.bulb_speed.is_none() {
            self.load_speeds();
        }
        let (property, label) = self.bulb_speed.clone().ok_or_else(|| {
            DeviceError::new(ErrorKind::Conflict, BULB_ADVICE).with_reason("camera-needs-bulb")
        })?;
        self.set_speed_label(property, &label)
            .map_err(|error| error.during("select bulb"))
    }

    /// Write a shutter speed and remember the one the user had, so that a camera is not left in
    /// bulb.
    fn set_speed_label(&mut self, property: &'static str, label: &str) -> GpResult<()> {
        if self.restore.iter().any(|(name, _)| *name == property) {
            return self.set(property, label);
        }
        self.change(property, label)
    }

    /// Select the nearest shutter speed and return it.
    fn set_speed(&mut self, seconds: f64) -> DeviceResult<Duration> {
        if self.speeds.is_empty() {
            self.load_speeds();
        }
        let (label, selected) = settings::nearest_speed(&self.speeds, seconds)
            .cloned()
            .ok_or_else(|| DeviceError::not_supported("setting the shutter speed"))?;
        self.set_speed_label(self.speed_property, &label)
            .map_err(|error| error.during("set the shutter speed"))?;
        Ok(Duration::try_from_secs_f64(selected).unwrap_or_default())
    }

    /// Forget events from before the exposure. A picture the user took at the camera must not be
    /// mistaken for the coming one, because that one is deleted after the download.
    pub(crate) fn drain_events(&mut self) {
        self.companions.clear();
        for _ in 0..50 {
            match self.io.wait_event(Duration::from_millis(10)) {
                Ok(CameraEvent::Timeout) | Err(_) => break,
                Ok(_) => {}
            }
        }
    }

    /// Take a picture the camera times itself.
    pub(crate) fn capture(
        &mut self,
        exposure: Duration,
        control: &Control,
    ) -> DeviceResult<CameraFile> {
        // The plain capture of libgphoto2 focuses first, and a Canon body whose lens finds no focus,
        // as in the dark, then takes no picture (GP_ERROR_CAMERA_BUSY; seen with an EOS 550D).
        if self.maker == Maker::Canon && self.eos_immediate {
            match self.set(EOS_RELEASE, EOS_IMMEDIATE) {
                Ok(()) => {
                    self.shutter = Some(BulbControl::EosRemoteRelease);
                    self.close_shutter()?;
                    return self.wait_for_image(exposure, control);
                }
                Err(error) if error.is_transport() => {
                    return Err(error.during("take the picture"));
                }
                Err(error) => tracing::debug!(%error, "release without focusing refused"),
            }
        }
        let file = self
            .io
            .capture()
            .map_err(|error| error.during("take the picture"))?;
        if file.is_jpeg() {
            self.companions.push(file);
            return self.wait_for_image(Duration::ZERO, control);
        }
        self.wait_for_companion();
        Ok(file)
    }

    pub(crate) fn open_shutter(&mut self) -> DeviceResult<()> {
        let toggle_first = match self.maker {
            Maker::Nikon => true,
            Maker::Canon => false,
            Maker::Other => self.io.get("bulb").is_ok(),
        };
        let order = if toggle_first {
            [BulbControl::Toggle, BulbControl::EosRemoteRelease]
        } else {
            [BulbControl::EosRemoteRelease, BulbControl::Toggle]
        };
        let mut result = Err(GpError::NOT_SUPPORTED);
        for control in order {
            result = match control {
                BulbControl::Toggle => self.toggle_bulb(true),
                BulbControl::EosRemoteRelease => {
                    let values = self.eos_press.clone();
                    self.set_first(EOS_RELEASE, &values)
                }
            };
            match result {
                Ok(()) => {
                    self.shutter = Some(control);
                    return Ok(());
                }
                Err(error) => tracing::debug!(?control, %error, "bulb control refused"),
            }
        }
        result.map_err(|error| error.during("open the shutter for a bulb exposure"))
    }

    fn set_first(&mut self, name: &str, values: &[&str]) -> GpResult<()> {
        let mut result = Err(GpError::NOT_SUPPORTED);
        for value in values {
            result = self.set(name, value);
            if result.is_ok() {
                tracing::debug!(name, value, "shutter control");
                break;
            }
        }
        result
    }

    fn toggle_bulb(&mut self, open: bool) -> GpResult<()> {
        let values = if open {
            ["1", "on", "true", "yes"]
        } else {
            ["0", "off", "false", "no"]
        };
        self.set_first("bulb", &values)
    }

    fn release_eos(&mut self) -> GpResult<()> {
        let values = self.eos_release.clone();
        self.set_first(EOS_RELEASE, &values)
    }

    /// Close the shutter, first through the control that opened it.
    pub(crate) fn close_shutter(&mut self) -> DeviceResult<()> {
        let Some(control) = self.shutter else {
            return Ok(());
        };
        let mut result = Ok(());
        for attempt in 0..RELEASE_TRIES {
            if attempt > 0 {
                sleep(self.timing.retry);
            }
            result = match control {
                BulbControl::Toggle => self.toggle_bulb(false).or_else(|_| self.release_eos()),
                BulbControl::EosRemoteRelease => {
                    self.release_eos().or_else(|_| self.toggle_bulb(false))
                }
            };
            match result {
                Ok(()) => {
                    self.shutter = None;
                    return Ok(());
                }
                Err(error) => tracing::warn!(%error, attempt, "cannot close the shutter"),
            }
        }
        result.map_err(|error| {
            DeviceError::new(
                ErrorKind::Driver,
                format!("the shutter may still be open, switch the camera off: {error}"),
            )
            .with_reason("camera-shutter-stuck")
        })
    }

    /// Wait for the image after the shutter has closed. An aborted exposure waits less.
    pub(crate) fn wait_for_image(
        &mut self,
        exposure: Duration,
        control: &Control,
    ) -> DeviceResult<CameraFile> {
        let mut deadline = Instant::now() + exposure + self.timing.file;
        let (mut aborted, mut closing) = (false, false);
        let mut errors = 0;
        loop {
            if !aborted && control.is_cancelled() {
                aborted = true;
                deadline = deadline.min(Instant::now() + self.timing.aborted_file);
            }
            if !closing && control.is_closing() {
                closing = true;
                deadline = deadline.min(Instant::now() + self.timing.closing_file);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(DeviceError::new(
                    ErrorKind::Timeout,
                    "the camera did not report the image of the exposure",
                ));
            }
            match self.io.wait_event(left.min(self.timing.event)) {
                Ok(CameraEvent::FileAdded(file)) if file.is_jpeg() => self.companions.push(file),
                Ok(CameraEvent::FileAdded(file)) => {
                    self.wait_for_companion();
                    return Ok(file);
                }
                Ok(_) | Err(GpError::TIMEOUT) => errors = 0,
                Err(error) => {
                    errors += 1;
                    if errors >= 3 {
                        return Err(error.during("wait for the image"));
                    }
                    sleep(self.timing.retry);
                }
            }
        }
    }

    /// With a RAW+JPEG format, the JPEG file comes too and is deleted with the RAW file.
    fn wait_for_companion(&mut self) {
        if !settings::has_jpeg(&self.format) || !self.companions.is_empty() {
            return;
        }
        let deadline = Instant::now() + self.timing.companion;
        while Instant::now() < deadline {
            match self.io.wait_event(self.timing.event) {
                Ok(CameraEvent::FileAdded(file)) if file.is_jpeg() => {
                    self.companions.push(file);
                    return;
                }
                Ok(_) | Err(GpError::TIMEOUT) => {}
                Err(_) => return,
            }
        }
    }

    pub(crate) fn take_companions(&mut self) -> Vec<CameraFile> {
        std::mem::take(&mut self.companions)
    }

    // --- files ---

    /// Transfer a file into `sink`.
    pub(crate) fn read_file(
        &mut self,
        file: &CameraFile,
        sink: &mut dyn FnMut(&[u8]),
    ) -> DeviceResult<()> {
        let mut result = self.io.read_file(file, sink);
        for _ in 1..BUSY_TRIES {
            if result != Err(GpError::BUSY) {
                break;
            }
            sleep(self.timing.retry);
            result = self.io.read_file(file, sink);
        }
        result.map_err(|error| error.during(&format!("download {file}")))
    }

    pub(crate) fn delete(&mut self, files: impl IntoIterator<Item = CameraFile>) {
        for file in files {
            match self.io.delete_file(&file) {
                Ok(()) => tracing::debug!(%file, "deleted from the camera"),
                Err(error) => tracing::warn!(%file, %error, "cannot delete from the camera"),
            }
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Err(error) = self.close_shutter() {
            tracing::error!(%error, "closing the camera");
        }
        if self.lost {
            return;
        }
        for (name, value) in std::mem::take(&mut self.restore).into_iter().rev() {
            if let Err(error) = self.set(name, &value) {
                tracing::warn!(name, value, %error, "cannot restore a camera setting");
            }
        }
    }
}
