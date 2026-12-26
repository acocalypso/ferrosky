// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/Equipment/MyCamera/EDCamera.cs

//! One opened camera on the library's thread: settings, the exposure and its image.
//!
//! No call waits for an exposure. [`Session::tick`] and [`Session::handle`] move it on, so that
//! the thread keeps delivering events while the shutter is open.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use ferrosky_core::clock::Clock;
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::frame::{FramePool, RawFrame};
use ferrosky_raw::DecodedRaw;

use crate::ffi::{
    Api, BUTTON_FULL_NO_AF, BUTTON_OFF, COMMAND_BULB_END, COMMAND_BULB_START,
    COMMAND_EXTEND_SHUTDOWN, COMMAND_SHUTTER_BUTTON, COMMAND_TAKE_PICTURE, EdsError, EdsResult,
    Event, Item, PROP_AE_MODE, PROP_BATTERY, PROP_FIRMWARE, PROP_IMAGE_QUALITY, PROP_ISO,
    PROP_SAVE_TO, PROP_TV, Ref, SAVE_TO_HOST, Watch,
};
use crate::tables::{self, AE_BULB, AE_MANUAL, RAW_FORMATS, TV_BULB};

/// Longer exposures need bulb.
const LONGEST_TIMED_S: f64 = 30.0;
/// Shorter exposures cannot be timed by hand.
const SHORTEST_BULB_S: f64 = 1.0;
/// A shutter speed this close to the requested time matches it.
const SPEED_TOLERANCE: f64 = 0.05;
const RELEASE_TRIES: u32 = 5;
/// The EOS 500D answers this to a successful start of a bulb exposure.
const BULB_STARTED: EdsError = EdsError(0xad19);
/// A later end than this is recorded as the exposure time.
const LATE: Duration = Duration::from_millis(100);

const MODE_ADVICE: &str = "the camera must be in manual (M) or bulb (B) mode; turn the mode dial";
const BULB_ADVICE: &str = "this exposure time needs bulb: turn the mode dial of the camera to B, \
    or select BULB as the shutter speed in mode M if the dial has no B";

/// Decodes the bytes of a RAW file.
pub(crate) type Decode =
    Arc<dyn Fn(&[u8], &FramePool) -> io::Result<DecodedRaw> + Send + Sync + 'static>;

/// Time limits, shortened in tests.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Timing {
    /// Between two attempts.
    pub(crate) retry: Duration,
    /// For a busy camera to accept a setting or command.
    pub(crate) busy: Duration,
    /// For the image, beyond the exposure time that the camera may spend on a dark frame.
    pub(crate) image: Duration,
    /// For the image of an aborted exposure.
    pub(crate) aborted: Duration,
    /// For that image while disconnecting.
    pub(crate) closing: Duration,
    /// For the transfer of an image.
    pub(crate) transfer: Duration,
    /// Age of the shown ISO and battery level.
    pub(crate) readings: Duration,
    /// For the answer of the library's thread to a call without a transfer.
    pub(crate) call: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            retry: Duration::from_millis(200),
            busy: Duration::from_secs(10),
            image: Duration::from_secs(100),
            aborted: Duration::from_secs(20),
            closing: Duration::from_secs(5),
            transfer: Duration::from_mins(2),
            readings: Duration::from_secs(5),
            call: Duration::from_mins(3),
        }
    }
}

pub(crate) fn lost() -> DeviceError {
    DeviceError::new(
        ErrorKind::Disconnected,
        "the camera was removed or switched off",
    )
    .with_reason("camera-disconnected")
}

fn conflict(message: &str, reason: &'static str) -> DeviceError {
    DeviceError::new(ErrorKind::Conflict, message).with_reason(reason)
}

/// Waits while the library may deliver events; they are handled later.
pub(crate) fn pause(api: &dyn Api, time: Duration) {
    let end = Instant::now() + time;
    loop {
        api.pump();
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return;
        }
        std::thread::sleep(left.min(Duration::from_millis(10)));
    }
}

/// Repeats a call while the camera is busy.
fn patient<T>(
    api: &dyn Api,
    timing: Timing,
    mut call: impl FnMut() -> EdsResult<T>,
) -> EdsResult<T> {
    let end = Instant::now() + timing.busy;
    loop {
        match call() {
            Err(EdsError::BUSY) if Instant::now() < end => pause(api, timing.retry),
            result => return result,
        }
    }
}

/// Cancels the transfer of an image nobody wants and gives its reference back.
pub(crate) fn dismiss(api: &dyn Api, item: Ref) {
    if let Err(error) = api.cancel_download(item) {
        tracing::debug!(%error, "cannot cancel a transfer");
    }
    api.release(item);
}

/// How an exposure is taken.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Plan {
    /// Of the selected shutter speed, or the requested time with bulb.
    duration: Duration,
    bulb: bool,
}

/// What has to be let go to close the shutter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Held {
    Bulb,
    Button,
}

struct Shot {
    started: Instant,
    stamp: jiff::Timestamp,
    duration: Duration,
}

enum Phase {
    Idle,
    /// The mirror is up; the shutter opens at `until`.
    Mirror {
        until: Instant,
        plan: Plan,
    },
    /// Bulb: the driver closes the shutter.
    Open(Shot),
    /// The camera ends the exposure or prepares the image.
    Waiting {
        shot: Shot,
        deadline: Instant,
    },
    Ready {
        shot: Shot,
        image: Ref,
        info: Item,
    },
    Failed(DeviceError),
}

/// Readings of the camera.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Readings {
    pub(crate) iso: Option<i32>,
    pub(crate) battery_pct: Option<f64>,
}

/// Everything about an opened camera.
pub(crate) struct Session {
    pub(crate) camera: Ref,
    pub(crate) identity: String,
    pub(crate) model: String,
    pub(crate) port: String,
    pub(crate) lost: bool,
    pub(crate) format: String,
    pub(crate) firmware: Option<String>,
    pub(crate) black_level: Option<u32>,
    /// Wait between raising the mirror and opening the shutter; zero without mirror lock-up.
    pub(crate) mirror_delay: Duration,
    clock: Arc<dyn Clock>,
    decode: Decode,
    timing: Timing,
    /// `(ISO, code)`
    isos: Vec<(i32, u32)>,
    /// `(seconds, code)`
    speeds: Vec<(f64, u32)>,
    /// Mode M with bulb as the shutter speed, which the bulb commands control.
    bulb_by_speed: bool,
    bulb_commands: bool,
    held: Option<Held>,
    phase: Phase,
    /// The image of an aborted exposure may come until then.
    unwanted: Option<Instant>,
    readings: Readings,
    read_at: Option<Instant>,
    /// Settings to write back.
    restore: Vec<(u32, u32)>,
}

/// Who a session belongs to.
pub(crate) struct Opened {
    pub(crate) camera: Ref,
    pub(crate) identity: String,
    pub(crate) model: String,
    pub(crate) port: String,
}

impl Session {
    /// Wraps a camera whose session is open. [`prepare`](Self::prepare) comes next.
    pub(crate) fn new(
        opened: Opened,
        decode: Decode,
        clock: Arc<dyn Clock>,
        mirror_delay: Duration,
        timing: Timing,
    ) -> Self {
        Self {
            camera: opened.camera,
            identity: opened.identity,
            model: opened.model,
            port: opened.port,
            lost: false,
            format: String::new(),
            firmware: None,
            black_level: None,
            mirror_delay,
            clock,
            decode,
            timing,
            isos: Vec::new(),
            speeds: Vec::new(),
            bulb_by_speed: false,
            bulb_commands: true,
            held: None,
            phase: Phase::Idle,
            unwanted: None,
            readings: Readings::default(),
            read_at: None,
            restore: Vec::new(),
        }
    }

    /// Sets the camera up for RAW images that go to the host.
    pub(crate) fn prepare(&mut self, api: &dyn Api) -> DeviceResult<()> {
        self.require_mode(api)?;
        self.load_isos(api);
        self.load_speeds(api);
        self.firmware = api
            .text(self.camera, PROP_FIRMWARE)
            .ok()
            .filter(|version| !version.is_empty());
        self.select_raw_format(api)?;
        self.set(api, PROP_SAVE_TO, SAVE_TO_HOST)
            .map_err(|error| error.during("send the images to the computer"))?;
        if let Err(error) = api.announce_space(self.camera) {
            tracing::warn!(%error, "cannot announce the free space to the camera");
        }
        api.subscribe(self.camera)
            .map_err(|error| error.during("receive the events of the camera"))?;
        self.read(api)
    }

    fn set(&self, api: &dyn Api, property: u32, value: u32) -> EdsResult<()> {
        patient(api, self.timing, || {
            api.set_number(self.camera, property, value)
        })
    }

    fn command(&self, api: &dyn Api, command: u32, parameter: i32) -> EdsResult<()> {
        patient(api, self.timing, || {
            api.command(self.camera, command, parameter)
        })
    }

    /// Changes a setting for the time of the connection.
    fn change(&mut self, api: &dyn Api, property: u32, value: u32) -> EdsResult<()> {
        let before = api.number(self.camera, property).ok();
        if before == Some(value) {
            return Ok(());
        }
        self.set(api, property, value)?;
        if let Some(before) = before
            && self.restore.iter().all(|(other, _)| *other != property)
        {
            self.restore.push((property, before));
        }
        Ok(())
    }

    // --- settings ---

    /// Whether the dial is on bulb, or an error when it is neither on M nor on B.
    fn require_mode(&mut self, api: &dyn Api) -> DeviceResult<bool> {
        let mode = api
            .number(self.camera, PROP_AE_MODE)
            .map_err(|error| error.during("read the exposure mode"))?;
        // Bodies without a B on the dial have bulb as a shutter speed of mode M.
        self.bulb_by_speed = mode == AE_MANUAL && api.number(self.camera, PROP_TV) == Ok(TV_BULB);
        match mode {
            AE_BULB => Ok(true),
            AE_MANUAL => Ok(false),
            _ => Err(conflict(MODE_ADVICE, "camera-mode-not-manual")),
        }
    }

    fn load_isos(&mut self, api: &dyn Api) {
        let codes = api.choices(self.camera, PROP_ISO).unwrap_or_default();
        self.isos = codes
            .into_iter()
            .filter_map(|code| tables::iso(code).map(|iso| (iso, code)))
            .collect();
        self.isos.sort_unstable();
        if self.isos.is_empty() {
            tracing::warn!("the camera offers no ISO values");
        }
    }

    /// Reads the shutter speeds and returns whether bulb is one of them.
    fn load_speeds(&mut self, api: &dyn Api) -> bool {
        let codes = api.choices(self.camera, PROP_TV).unwrap_or_default();
        let bulb = codes.contains(&TV_BULB);
        self.speeds.clear();
        for code in codes {
            match tables::shutter_speed(code) {
                Some(seconds) => self.speeds.push((seconds, code)),
                None if code == TV_BULB => {}
                None => tracing::debug!(code, "unknown shutter speed code"),
            }
        }
        bulb
    }

    fn select_raw_format(&mut self, api: &dyn Api) -> DeviceResult<()> {
        let offered = api
            .choices(self.camera, PROP_IMAGE_QUALITY)
            .unwrap_or_default();
        for format in RAW_FORMATS {
            if !offered.is_empty() && !offered.contains(&format) {
                continue;
            }
            match self.change(api, PROP_IMAGE_QUALITY, format) {
                Ok(()) => {
                    self.format = tables::format_name(format);
                    return Ok(());
                }
                Err(error) if error.is_lost() => return Err(error.during("select RAW images")),
                Err(error) => tracing::debug!(%error, format, "RAW format refused"),
            }
        }
        // Other RAW sizes and RAW with JPEG work, too, when the user selected them.
        match api.number(self.camera, PROP_IMAGE_QUALITY) {
            Ok(format) if tables::is_raw(format) => {
                self.format = tables::format_name(format);
                Ok(())
            }
            _ => Err(DeviceError::new(
                ErrorKind::NotSupported,
                "the camera could not be switched to a RAW image format",
            )),
        }
    }

    /// Selectable ISO values in ascending order.
    pub(crate) fn iso_values(&self) -> Vec<i32> {
        self.isos.iter().map(|(iso, _)| *iso).collect()
    }

    pub(crate) fn set_iso(&mut self, api: &dyn Api, iso: i32) -> DeviceResult<()> {
        self.require_mode(api)?;
        let Some(&(_, code)) = self.isos.iter().find(|(value, _)| *value == iso) else {
            let values: Vec<String> = self.isos.iter().map(|(iso, _)| iso.to_string()).collect();
            return Err(DeviceError::invalid(format!(
                "ISO {iso} is not available; the camera offers {}",
                values.join(", ")
            )));
        };
        self.set(api, PROP_ISO, code)
            .map_err(|error| error.during("set the ISO"))?;
        self.read(api)
    }

    /// The shortest shutter speed in seconds.
    pub(crate) fn exposure_min_s(&self) -> f64 {
        self.speeds
            .iter()
            .map(|(seconds, _)| *seconds)
            .reduce(f64::min)
            .unwrap_or(0.0)
    }

    fn read(&mut self, api: &dyn Api) -> DeviceResult<()> {
        match api.number(self.camera, PROP_ISO) {
            Ok(code) => self.readings.iso = tables::iso(code),
            Err(error) if error.is_lost() => return Err(error.during("read the ISO")),
            Err(error) => tracing::debug!(%error, "cannot read the ISO"),
        }
        match api.number(self.camera, PROP_BATTERY) {
            Ok(code) => self.readings.battery_pct = tables::battery(code),
            Err(error) if error.is_lost() => return Err(error.during("read the battery level")),
            Err(error) => tracing::debug!(%error, "cannot read the battery level"),
        }
        self.read_at = Some(Instant::now());
        Ok(())
    }

    /// ISO and battery level. They are not read during an exposure.
    pub(crate) fn readings(&mut self, api: &dyn Api) -> DeviceResult<Readings> {
        let old = self
            .read_at
            .is_none_or(|at| at.elapsed() >= self.timing.readings);
        if old && matches!(self.phase, Phase::Idle | Phase::Failed(_)) {
            self.read(api)?;
        }
        Ok(self.readings)
    }

    // --- exposure ---

    /// Checks the mode and selects the shutter speed.
    fn plan(&mut self, api: &dyn Api, duration: Duration) -> DeviceResult<Plan> {
        let seconds = duration.as_secs_f64();
        let bulb = Plan {
            duration,
            bulb: true,
        };
        if self.require_mode(api)? {
            if seconds < SHORTEST_BULB_S {
                return Err(conflict(
                    "the camera is in bulb mode; exposures shorter than 1 s need mode M",
                    "camera-mode-not-manual",
                ));
            }
            return Ok(bulb);
        }
        let bulb_possible = self.load_speeds(api) || self.bulb_by_speed;
        if seconds <= LONGEST_TIMED_S {
            let (speed, code) = tables::nearest(&self.speeds, seconds)
                .ok_or_else(|| DeviceError::not_supported("setting the shutter speed"))?;
            let matches = (speed - seconds).abs() <= seconds * SPEED_TOLERANCE;
            if matches || seconds < SHORTEST_BULB_S || !bulb_possible {
                self.change(api, PROP_TV, code)
                    .map_err(|error| error.during("set the shutter speed"))?;
                self.bulb_by_speed = false;
                return Ok(Plan {
                    duration: Duration::try_from_secs_f64(speed).unwrap_or(duration),
                    bulb: false,
                });
            }
        }
        if !bulb_possible {
            return Err(conflict(BULB_ADVICE, "camera-needs-bulb"));
        }
        self.change(api, PROP_TV, TV_BULB)
            .map_err(|error| error.during("select bulb"))?;
        for attempt in 0..RELEASE_TRIES {
            if attempt > 0 {
                pause(api, self.timing.retry);
            }
            self.require_mode(api)?;
            if self.bulb_by_speed {
                return Ok(bulb);
            }
        }
        Err(conflict(BULB_ADVICE, "camera-needs-bulb"))
    }

    /// Opens the shutter, or raises the mirror with mirror lock-up.
    fn press(&mut self, api: &dyn Api, bulb: bool) -> DeviceResult<()> {
        if bulb && self.bulb_by_speed && self.bulb_commands {
            match self.command(api, COMMAND_BULB_START, 0) {
                Ok(()) | Err(BULB_STARTED) => {
                    self.held = Some(Held::Bulb);
                    return Ok(());
                }
                Err(error) if error == EdsError::MIRROR_UP || error.is_lost() => {
                    return Err(error.during("start the exposure"));
                }
                Err(error) => tracing::debug!(%error, "bulb command refused"),
            }
        }
        match self.command(api, COMMAND_SHUTTER_BUTTON, BUTTON_FULL_NO_AF) {
            Ok(()) => {
                if bulb && self.bulb_by_speed {
                    self.bulb_commands = false;
                }
                self.held = Some(Held::Button);
                return Ok(());
            }
            Err(error) if error.is_lost() => return Err(error.during("start the exposure")),
            Err(error) => {
                // A failed press may leave the button half pressed.
                let _ = api.command(self.camera, COMMAND_SHUTTER_BUTTON, BUTTON_OFF);
                if bulb || error == EdsError::MIRROR_UP {
                    return Err(error.during("start the exposure"));
                }
                tracing::debug!(%error, "shutter button refused");
            }
        }
        // Old bodies such as the EOS 450D know only this command, and nothing is held then.
        self.command(api, COMMAND_TAKE_PICTURE, 0)
            .map_err(|error| error.during("start the exposure"))
    }

    /// Lets go what [`press`](Self::press) holds.
    fn let_go(&mut self, api: &dyn Api) -> DeviceResult<()> {
        let Some(held) = self.held else {
            return Ok(());
        };
        let button = || api.command(self.camera, COMMAND_SHUTTER_BUTTON, BUTTON_OFF);
        let mut result = Ok(());
        for attempt in 0..RELEASE_TRIES {
            if attempt > 0 {
                pause(api, self.timing.retry);
            }
            result = match held {
                Held::Bulb => api
                    .command(self.camera, COMMAND_BULB_END, 0)
                    .or_else(|_| button()),
                Held::Button => button(),
            };
            match result {
                Ok(()) => {
                    self.held = None;
                    return Ok(());
                }
                Err(error) if error.is_lost() => return Err(error.during("close the shutter")),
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

    /// No image of an earlier exposure is on its way.
    pub(crate) fn is_settled(&self) -> bool {
        self.unwanted.is_none()
    }

    pub(crate) fn start(&mut self, api: &dyn Api, duration: Duration) -> DeviceResult<()> {
        self.abort(api)?;
        let plan = self.plan(api, duration)?;
        if self.mirror_delay.is_zero() {
            return self.expose(api, plan);
        }
        // The first press raises the mirror, the second one opens the shutter.
        self.press(api, plan.bulb)?;
        self.let_go(api)?;
        self.phase = Phase::Mirror {
            until: Instant::now() + self.mirror_delay,
            plan,
        };
        Ok(())
    }

    fn expose(&mut self, api: &dyn Api, plan: Plan) -> DeviceResult<()> {
        self.press(api, plan.bulb)?;
        let shot = Shot {
            started: Instant::now(),
            stamp: self.clock.now(),
            duration: plan.duration,
        };
        if plan.bulb {
            self.phase = Phase::Open(shot);
            return Ok(());
        }
        self.let_go(api)?;
        self.wait_for_image(shot, plan.duration);
        Ok(())
    }

    /// `left` is how long the shutter stays open from now on.
    fn wait_for_image(&mut self, shot: Shot, left: Duration) {
        let deadline = Instant::now() + left + shot.duration + self.timing.image;
        self.phase = Phase::Waiting { shot, deadline };
    }

    /// Does what is due by now.
    pub(crate) fn tick(&mut self, api: &dyn Api) {
        if self.lost {
            return;
        }
        let now = Instant::now();
        if self.unwanted.is_some_and(|until| now >= until) {
            self.unwanted = None;
        }
        let result = match &self.phase {
            Phase::Mirror { until, plan } if now >= *until => {
                let plan = *plan;
                self.expose(api, plan)
            }
            Phase::Open(shot) if now >= shot.started + shot.duration => self.close_shutter(api),
            Phase::Waiting { deadline, .. } if now >= *deadline => Err(DeviceError::new(
                ErrorKind::Timeout,
                "the camera did not send the image of the exposure",
            )),
            _ => Ok(()),
        };
        if let Err(error) = result {
            self.fail(error);
        }
    }

    fn fail(&mut self, error: DeviceError) {
        self.lost |= error.kind == ErrorKind::Disconnected;
        self.phase = Phase::Failed(error);
    }

    /// Ends a bulb exposure.
    fn close_shutter(&mut self, api: &dyn Api) -> DeviceResult<()> {
        let Phase::Open(mut shot) = std::mem::replace(&mut self.phase, Phase::Idle) else {
            return Ok(());
        };
        self.let_go(api)?;
        let open = shot.started.elapsed();
        if open > shot.duration + LATE {
            tracing::warn!(?open, "the shutter closed late");
            shot.duration = open;
        }
        self.wait_for_image(shot, Duration::ZERO);
        Ok(())
    }

    /// Takes an event of this camera.
    pub(crate) fn handle(&mut self, api: &dyn Api, event: Event) {
        match event {
            Event::Transfer(image) => self.receive(api, image),
            Event::PropertyChanged(_) => self.read_at = None,
            Event::Shutdown => {
                tracing::warn!(
                    camera = self.model,
                    "the camera was removed or switched off"
                );
                self.lost = true;
            }
            Event::ShutdownSoon => {
                if let Err(error) = api.command(self.camera, COMMAND_EXTEND_SHUTDOWN, 0) {
                    tracing::warn!(%error, "cannot keep the camera awake");
                }
            }
            Event::CaptureError(code) => self.capture_failed(api, EdsError(code)),
            Event::InternalError => tracing::error!("the Canon library reports an internal error"),
        }
    }

    fn capture_failed(&mut self, api: &dyn Api, error: EdsError) {
        if !matches!(self.phase, Phase::Open(_) | Phase::Waiting { .. }) {
            // The aborted exposure gives no image.
            self.unwanted = None;
            return;
        }
        let failure = match self.let_go(api) {
            Ok(()) => DeviceError::new(
                ErrorKind::Driver,
                format!("the camera could not take the picture: {error}"),
            ),
            Err(stuck) => stuck,
        };
        self.fail(failure);
    }

    /// Takes the image the camera wants to send.
    fn receive(&mut self, api: &dyn Api, image: Ref) {
        let info = match api.item(image) {
            Ok(info) => info,
            Err(error) => {
                dismiss(api, image);
                if matches!(self.phase, Phase::Open(_) | Phase::Waiting { .. }) {
                    let _ = self.let_go(api);
                    self.fail(error.during("read the information of the image"));
                }
                return;
            }
        };
        let name = info.name.to_ascii_lowercase();
        if [".jpg", ".jpeg", ".hif"]
            .iter()
            .any(|end| name.ends_with(end))
        {
            // The second file of a RAW + JPEG format.
            dismiss(api, image);
            return;
        }
        match std::mem::replace(&mut self.phase, Phase::Idle) {
            Phase::Open(mut shot) => {
                // The camera ended the exposure on its own.
                shot.duration = shot.duration.min(shot.started.elapsed());
                if let Err(error) = self.let_go(api) {
                    dismiss(api, image);
                    self.fail(error);
                    return;
                }
                self.phase = Phase::Ready { shot, image, info };
            }
            Phase::Waiting { shot, .. } => self.phase = Phase::Ready { shot, image, info },
            other => {
                self.phase = other;
                if self.unwanted.take().is_none() {
                    tracing::warn!(name, "discarding an image no exposure asked for");
                }
                dismiss(api, image);
            }
        }
    }

    /// Whether the image can be transferred, or the error of a failed exposure.
    pub(crate) fn image_ready(&mut self) -> DeviceResult<bool> {
        match std::mem::replace(&mut self.phase, Phase::Idle) {
            Phase::Failed(error) => Err(error),
            Phase::Idle => Err(DeviceError::new(
                ErrorKind::Driver,
                "no exposure is running",
            )),
            other => {
                self.phase = other;
                Ok(matches!(self.phase, Phase::Ready { .. }))
            }
        }
    }

    /// Ends an exposure and discards its image; does nothing without one.
    pub(crate) fn abort(&mut self, api: &dyn Api) -> DeviceResult<()> {
        let now = Instant::now();
        match std::mem::replace(&mut self.phase, Phase::Idle) {
            Phase::Idle | Phase::Mirror { .. } | Phase::Failed(_) => {}
            Phase::Open(_) => self.unwanted = Some(now + self.timing.aborted),
            Phase::Waiting { shot, .. } => {
                // A timed exposure cannot be stopped.
                let end = (shot.started + shot.duration).max(now);
                self.unwanted = Some(end + self.timing.aborted);
            }
            Phase::Ready { image, .. } => dismiss(api, image),
        }
        self.let_go(api)
    }

    pub(crate) fn download(
        &mut self,
        api: &dyn Api,
        pool: &FramePool,
        cancel: &AtomicBool,
    ) -> DeviceResult<DecodedRaw> {
        let (shot, image, info) = match std::mem::replace(&mut self.phase, Phase::Idle) {
            Phase::Ready { shot, image, info } => (shot, image, info),
            other => {
                self.phase = other;
                return Err(DeviceError::busy("the camera has no completed image"));
            }
        };
        let watch = Watch {
            cancel,
            deadline: Instant::now() + self.timing.transfer,
        };
        let mut decoded = None;
        let decode = self.decode.clone();
        let transferred = if watch.stop() {
            Err(EdsError::CANCELLED)
        } else {
            api.download(image, info.size, &watch, &mut |bytes| {
                decoded = Some(decode(bytes, pool));
            })
        };
        if let Err(error) = transferred {
            dismiss(api, image);
            return Err(if error.is_lost() {
                error.during("download the image")
            } else if cancel.load(Ordering::Relaxed) {
                DeviceError::cancelled()
            } else if watch.stop() {
                DeviceError::new(
                    ErrorKind::Timeout,
                    "the camera did not finish the transfer of the image",
                )
            } else {
                error.during("download the image")
            });
        }
        api.release(image);
        let mut decoded = decoded
            .unwrap_or_else(|| Err(io::Error::other("the file is empty")))
            .map_err(|error| {
                DeviceError::new(
                    ErrorKind::Driver,
                    format!(
                        "cannot read the RAW file {}; the image is lost: {error}",
                        info.name
                    ),
                )
            })?;
        decoded.frame = RawFrame {
            exposure_start: shot.stamp,
            exposure_duration: shot.duration,
            ..decoded.frame
        };
        self.black_level = decoded.black_level;
        Ok(decoded)
    }

    /// Restores the camera, ends the session and gives the camera back.
    pub(crate) fn close(mut self, api: &dyn Api) {
        if let Phase::Ready { image, .. } = &self.phase {
            dismiss(api, *image);
        }
        if !self.lost {
            if let Err(error) = self.let_go(api) {
                tracing::error!(%error, "closing the camera");
            }
            for (property, value) in std::mem::take(&mut self.restore).into_iter().rev() {
                if let Err(error) = self.set(api, property, value) {
                    tracing::warn!(property, value, %error, "cannot restore a camera setting");
                }
            }
        }
        if let Err(error) = api.close_session(self.camera) {
            tracing::debug!(%error, "cannot close the session of the camera");
        }
        api.release(self.camera);
    }
}
