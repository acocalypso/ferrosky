// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/SDK/CameraSDKs/SBIGSDK/SbigSdk.cs

//! State owned by the one driver thread: the library, the open devices with their driver
//! instances and the sessions of the drivers.
//!
//! The universal driver is process-wide and has one current instance. Every open device keeps
//! its own instance, which is selected around each call and the previous one restored.

#![allow(
    clippy::useless_conversion,
    reason = "The driver's `unsigned long` is 32 or 64 bits, depending on the platform."
)]

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_equipment::DeviceThread;
use futures::FutureExt;

use crate::camera::CameraSession;
use crate::ffi::{
    Api, CFW_GET_INFO, CFW_UNKNOWN_MODEL, CameraBits, CameraInfo, Capabilities, CcdInfo, DEV_USB1,
    NO_CAMERA, NO_HANDLE, USB_SLOTS, UsbInfo, text,
};
use crate::wheel::WheelSession;

const MAX_SLOTS: u64 = 32;

/// Time limits.
#[derive(Clone, Copy)]
pub(crate) struct Timing {
    /// How long after the exposure the camera may still report it as running.
    pub(crate) image: Duration,
    /// How long after a move command the old position may still be reported.
    pub(crate) move_grace: Duration,
    /// Longest wheel move.
    pub(crate) motion: Duration,
    /// Longest wait for a wheel that calibrates while connecting.
    pub(crate) calibration: Duration,
    /// Pause between such polls.
    pub(crate) poll: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            image: Duration::from_secs(60),
            move_grace: Duration::from_millis(500),
            motion: Duration::from_secs(120),
            calibration: Duration::from_secs(10),
            poll: Duration::from_millis(500),
        }
    }
}

/// What a device told about itself when it was opened.
#[derive(Clone)]
pub(crate) struct DeviceInfo {
    pub(crate) ccd: CcdInfo,
    pub(crate) capabilities: Capabilities,
    pub(crate) bits: CameraBits,
    /// ADC bits.
    pub(crate) bit_depth: u8,
    /// Number of filter slots; `None` without a wheel.
    pub(crate) slots: Option<u16>,
}

/// A device with its driver instance.
struct Open {
    /// USB device type it was opened as.
    device_type: u16,
    handle: i16,
    owns_instance: bool,
    users: u32,
    name: String,
    info: DeviceInfo,
}

/// A discovered camera.
#[derive(Clone, Debug)]
pub(crate) struct Found {
    pub(crate) identity: String,
    pub(crate) name: String,
}

pub(crate) type Loader = Box<dyn Fn() -> DeviceResult<Box<dyn Api>> + Send>;

pub(crate) struct Hub {
    load: Loader,
    pub(crate) api: Option<Box<dyn Api>>,
    open: HashMap<String, Open>,
    /// Keyed by the token of the owning driver.
    pub(crate) sessions: HashMap<u64, CameraSession>,
    pub(crate) wheel_sessions: HashMap<u64, WheelSession>,
    /// Filter slots of cameras that were probed, so each is opened once for this.
    probed: HashMap<String, Option<u16>>,
    pub(crate) timing: Timing,
}

fn slug(text: &str) -> String {
    text.trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// A new driver instance. `owned` is false when the driver handed out the current one again.
struct Instance {
    handle: i16,
    previous: i16,
    owned: bool,
}

impl Instance {
    fn create(api: &dyn Api) -> DeviceResult<Self> {
        // Before the first open there is no instance to report.
        let previous = api.driver_handle().unwrap_or(NO_HANDLE);
        api.set_driver_handle(NO_HANDLE)?;
        let handle = api.open_driver().and_then(|()| api.driver_handle());
        match handle {
            Ok(handle) => Ok(Self {
                handle,
                previous,
                owned: handle != previous,
            }),
            Err(error) => {
                select(api, previous);
                Err(error)
            }
        }
    }

    /// Restores the previous instance and leaves this one open.
    fn keep(&self, api: &dyn Api) {
        if self.previous != self.handle {
            select(api, self.previous);
        }
    }

    fn close(&self, api: &dyn Api) {
        if self.owned
            && let Err(error) = api.close_driver()
        {
            tracing::debug!(%error, "SBIG driver close failed");
        }
        self.keep(api);
    }
}

fn select(api: &dyn Api, handle: i16) {
    if let Err(error) = api.set_driver_handle(handle) {
        tracing::debug!(%error, handle, "SBIG driver handle not restored");
    }
}

/// Runs `call` with `handle` as the current driver instance.
pub(crate) fn on_instance<R>(
    api: &dyn Api,
    handle: i16,
    call: impl FnOnce() -> DeviceResult<R>,
) -> DeviceResult<R> {
    let previous = api.driver_handle().unwrap_or(NO_HANDLE);
    api.set_driver_handle(handle)?;
    let result = call();
    if previous != handle {
        select(api, previous);
    }
    result
}

fn describe(api: &dyn Api, camera: &CameraInfo) -> DeviceResult<DeviceInfo> {
    // Only the PixCel cameras answer this; every other one has a 16-bit converter.
    let bit_depth = match api.adc_info() {
        Ok(adc) if adc.a2d_size == 1 => 12,
        _ => 16,
    };
    // The driver refuses the command when there is no wheel.
    let slots = api
        .filter_wheel(CFW_GET_INFO, 0)
        .ok()
        .filter(|cfw| cfw.model != CFW_UNKNOWN_MODEL)
        .map(|cfw| u64::from(cfw.result2))
        .filter(|slots| (1..=MAX_SLOTS).contains(slots))
        .and_then(|slots| u16::try_from(slots).ok());
    tracing::debug!(serial = %text(&camera.serial), ?slots, "opened an SBIG camera");
    Ok(DeviceInfo {
        ccd: api.ccd_info()?,
        capabilities: api.capabilities()?,
        bits: api.camera_bits()?,
        bit_depth,
        slots,
    })
}

/// Opens `device_type` on a new instance and checks the serial number. `None` when it is
/// another camera.
fn try_open(api: &dyn Api, device_type: u16, identity: &str) -> DeviceResult<Option<Open>> {
    let instance = Instance::create(api)?;
    if let Err(error) = api.open_device(device_type) {
        instance.close(api);
        return Err(error);
    }
    let described = (|| {
        if api.establish_link()? == NO_CAMERA {
            return Ok(None);
        }
        let camera = api.camera_info()?;
        if slug(&text(&camera.serial)) != identity {
            return Ok(None);
        }
        describe(api, &camera).map(Some)
    })();
    match described {
        Ok(Some(info)) => {
            instance.keep(api);
            Ok(Some(Open {
                device_type,
                handle: instance.handle,
                owns_instance: instance.owned,
                users: 1,
                name: text(&info.ccd.name),
                info,
            }))
        }
        other => {
            if let Err(error) = api.close_device() {
                tracing::debug!(%error, "SBIG device close failed");
            }
            instance.close(api);
            other.map(|_| None)
        }
    }
}

fn close_device(api: &dyn Api, open: &Open) {
    let closed = on_instance(api, open.handle, || {
        let device = api.close_device();
        if open.owns_instance
            && let Err(error) = api.close_driver()
        {
            tracing::debug!(%error, "SBIG driver close failed");
        }
        device
    });
    // A removed device cannot be closed cleanly; nothing else can be done with the error.
    if let Err(error) = closed {
        tracing::debug!(%error, "SBIG close failed");
    }
}

impl Hub {
    pub(crate) fn new(load: Loader, timing: Timing) -> Self {
        Self {
            load,
            api: None,
            open: HashMap::new(),
            sessions: HashMap::new(),
            wheel_sessions: HashMap::new(),
            probed: HashMap::new(),
            timing,
        }
    }

    /// Loads the library on first use; a failure is retried on the next call.
    pub(crate) fn api(&mut self) -> DeviceResult<&dyn Api> {
        if self.api.is_none() {
            self.api = Some((self.load)()?);
        }
        self.api
            .as_deref()
            .ok_or_else(|| DeviceError::new(ErrorKind::Internal, "SBIG library missing"))
    }

    fn query(&mut self) -> DeviceResult<Vec<UsbInfo>> {
        let api = self.api()?;
        let instance = Instance::create(api)?;
        let found = api.query_usb();
        instance.close(api);
        found
    }

    /// The USB cameras. The driver leaves out devices that are open, so those are added.
    pub(crate) fn cameras(&mut self) -> DeviceResult<Vec<Found>> {
        let mut cameras: Vec<Found> = self
            .query()?
            .into_iter()
            .filter(|usb| usb.camera_type != NO_CAMERA)
            .map(|usb| Found {
                identity: slug(&text(&usb.serial)),
                name: text(&usb.name),
            })
            .filter(|found| !found.identity.is_empty())
            .collect();
        for (identity, open) in &self.open {
            if !cameras.iter().any(|c| c.identity == *identity) {
                cameras.push(Found {
                    identity: identity.clone(),
                    name: open.name.clone(),
                });
            }
        }
        Ok(cameras)
    }

    /// The cameras with a filter wheel. A camera nobody uses is opened once to find out.
    pub(crate) fn wheels(&mut self) -> DeviceResult<Vec<Found>> {
        let mut wheels = Vec::new();
        for camera in self.cameras()? {
            let slots = if let Some(open) = self.open.get(&camera.identity) {
                open.info.slots
            } else if let Some(known) = self.probed.get(&camera.identity) {
                *known
            } else {
                match self.acquire(&camera.identity) {
                    Ok(info) => {
                        self.release_device(&camera.identity);
                        self.probed.insert(camera.identity.clone(), info.slots);
                        info.slots
                    }
                    Err(error) => {
                        tracing::warn!(%error, camera = %camera.identity, "cannot probe an SBIG camera");
                        None
                    }
                }
            };
            if slots.is_some() {
                wheels.push(camera);
            }
        }
        Ok(wheels)
    }

    /// Opens the camera with `identity`, or shares the device already open.
    pub(crate) fn acquire(&mut self, identity: &str) -> DeviceResult<DeviceInfo> {
        if let Some(open) = self.open.get_mut(identity) {
            open.users += 1;
            return Ok(open.info.clone());
        }
        let listed = self.query()?;
        let mut matches = listed
            .iter()
            .enumerate()
            .filter(|(_, usb)| slug(&text(&usb.serial)) == identity);
        let (position, _) = matches.next().ok_or_else(|| {
            DeviceError::new(
                ErrorKind::NotFound,
                format!("SBIG camera {identity} is not present or is in use"),
            )
        })?;
        if matches.next().is_some() {
            return Err(DeviceError::new(
                ErrorKind::Conflict,
                format!("several SBIG cameras report the serial number {identity}"),
            ));
        }
        // USB numbers follow the query order, but open devices may shift it. Try the expected
        // number first, then the others, and accept only the right serial number.
        let count = u16::try_from(listed.len() + self.open.len()).unwrap_or(USB_SLOTS);
        let expected = DEV_USB1 + u16::try_from(position).unwrap_or(0);
        let others = (0..count.min(USB_SLOTS)).map(|n| DEV_USB1 + n);
        let used: Vec<u16> = self.open.values().map(|o| o.device_type).collect();
        let api = self.api()?;
        let mut failure = None;
        for device_type in std::iter::once(expected)
            .chain(others.filter(|t| *t != expected))
            .filter(|t| !used.contains(t))
        {
            match try_open(api, device_type, identity) {
                Ok(Some(open)) => {
                    let info = open.info.clone();
                    self.open.insert(identity.to_owned(), open);
                    return Ok(info);
                }
                Ok(None) => {}
                Err(error) => failure = failure.or(Some(error)),
            }
        }
        Err(failure.unwrap_or_else(|| {
            DeviceError::new(
                ErrorKind::Disconnected,
                "SBIG camera identity changed while opening",
            )
        }))
    }

    /// Gives up one use of a device; the last one closes it.
    pub(crate) fn release_device(&mut self, identity: &str) {
        let Some(open) = self.open.get_mut(identity) else {
            return;
        };
        open.users -= 1;
        if open.users == 0
            && let Some(open) = self.open.remove(identity)
            && let Some(api) = self.api.as_deref()
        {
            close_device(api, &open);
        }
    }

    /// The library and the driver instance of an open device.
    pub(crate) fn instance(&self, identity: &str) -> DeviceResult<(&dyn Api, i16)> {
        match (self.api.as_deref(), self.open.get(identity)) {
            (Some(api), Some(open)) => Ok((api, open.handle)),
            _ => Err(DeviceError::not_connected()),
        }
    }
}

/// Releases the sessions when a driver is dropped without a disconnect.
pub(crate) fn release_on_drop(thread: &Arc<DeviceThread<Hub>>, token: u64) {
    // One poll sends the job to the driver thread; the reply is not awaited.
    let _ = thread
        .call(move |hub| {
            hub.close_camera(token);
            hub.close_wheel(token);
            Ok(())
        })
        .now_or_never();
}
