// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg <isbeorn86+NINA@googlemail.com> and the N.I.N.A. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/SDK/CameraSDKs/QHYSDK/QhyHandleRegistry.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyCamera/QHYCamera.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyFilterWheel/QHYFilterWheel.cs

//! Shared camera handles, exposure state and equipment trait adapters.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use ferrosky_core::clock::Clock;
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::frame::{FramePool, PixelsMut, RawFrame, SensorType};
use ferrosky_equipment::{
    CameraCaps, CameraDriver, CameraStatus, DeviceThread, ExposureRequest, FilterWheelCaps,
    FilterWheelDriver, FilterWheelStatus, RangeCaps, StreamRequest, SubFrame, VideoFrames,
};
use jiff::Timestamp;
use parking_lot::{Mutex, MutexGuard};

use crate::native::{Handle, Readout, Region, Sdk, Sensor};

const GAIN: u32 = 6;
const OFFSET: u32 = 7;
const EXPOSURE: u32 = 8;
const USB_LIMIT: u32 = 12;
const TEMPERATURE: u32 = 14;
const COOLER_POWER: u32 = 15;
const MANUAL_PWM: u32 = 16;
const COLOR: u32 = 20;
const BIN_MODES: [(u8, u32); 5] = [(2, 22), (3, 23), (4, 24), (6, 75), (8, 76)];
const MAX_FRAME_BYTES: usize = 512 * 1024 * 1024;
const EXPOSURE_GRACE: Duration = Duration::from_secs(30);
const WHEEL_TIMEOUT: Duration = Duration::from_secs(120);
const VIDEO_POLL: Duration = Duration::from_millis(1);

pub(crate) type Worker = Arc<DeviceThread<Native>>;
static NEXT_LEASE: AtomicU64 = AtomicU64::new(1);
static SDK_LIFETIME: Mutex<()> = Mutex::new(());

pub(crate) struct Native {
    sdk: Sdk,
    devices: BTreeMap<String, Device>,
    _sdk_lifetime: MutexGuard<'static, ()>,
}

struct Device {
    handle: Handle,
    camera: Option<CameraLease>,
    wheel: Option<WheelLease>,
    camera_uncertain: bool,
}

struct CameraLease {
    token: u64,
    sensor: Sensor,
    caps: CameraCaps,
    bin: u8,
    target_c: Option<f64>,
    exposure: Option<Exposure>,
    video: Option<Video>,
}

struct Video {
    region: Region,
    duration: Duration,
    /// Kept while the SDK has no frame for it yet.
    pixels: Option<PixelsMut>,
}

struct Exposure {
    region: Region,
    started: Timestamp,
    duration: Duration,
    direct: bool,
    deadline: Instant,
}

struct WheelLease {
    token: u64,
    slots: u16,
    target: Option<(u16, Instant)>,
}

#[derive(Clone, Copy)]
enum Role {
    Camera,
    Wheel,
}

pub(crate) struct Unit {
    pub(crate) id: String,
    pub(crate) name: String,
}

impl Native {
    pub(crate) fn open(path: &Path) -> DeviceResult<Self> {
        let sdk_lifetime = SDK_LIFETIME.lock();
        Ok(Self {
            sdk: Sdk::load(path)?,
            devices: BTreeMap::new(),
            _sdk_lifetime: sdk_lifetime,
        })
    }

    pub(crate) fn enumerate(&mut self, wheels: bool) -> DeviceResult<Vec<Unit>> {
        let ids = self.sdk.cameras()?;
        let mut units = Vec::with_capacity(ids.len());
        for id in ids {
            let model = self.sdk.model(&id).unwrap_or_else(|| id.clone());
            let name = if wheels {
                let Some(slots) = self.discover_wheel(&id) else {
                    continue;
                };
                format!("{model} {slots}-slot filter wheel")
            } else {
                model
            };
            units.push(Unit { id, name });
        }
        Ok(units)
    }

    fn discover_wheel(&self, id: &str) -> Option<u16> {
        if let Some(device) = self.devices.get(id) {
            return self.sdk.wheel_slots(&device.handle);
        }
        let handle = self.sdk.open(id).ok()?;
        let slots = self
            .sdk
            .initialize(&handle, false)
            .ok()
            .and_then(|()| self.sdk.wheel_slots(&handle));
        drop(handle);
        slots
    }

    fn ensure_device(&mut self, id: &str) -> DeviceResult<()> {
        if self.devices.contains_key(id) {
            return Ok(());
        }
        if self.devices.is_empty() {
            // The SDK opens only what it listed in this process, and the search may have run in
            // another one.
            self.sdk.cameras()?;
        }
        let handle = self.sdk.open(id)?;
        self.sdk.initialize(&handle, false)?;
        self.devices.insert(
            id.to_owned(),
            Device {
                handle,
                camera: None,
                wheel: None,
                camera_uncertain: false,
            },
        );
        Ok(())
    }

    fn acquire(&mut self, id: &str, role: Role, token: u64) -> DeviceResult<()> {
        self.ensure_device(id)?;
        let result = match role {
            Role::Camera => self.acquire_camera(id, token),
            Role::Wheel => self.acquire_wheel(id, token),
        };
        self.close_unused(id);
        result
    }

    fn acquire_camera(&mut self, id: &str, token: u64) -> DeviceResult<()> {
        let device = self
            .devices
            .get_mut(id)
            .ok_or_else(DeviceError::not_connected)?;
        if device.camera.is_some() {
            return Err(DeviceError::busy("QHY camera is already open"));
        }
        if device.camera_uncertain {
            return Err(DeviceError::new(
                ErrorKind::Conflict,
                "QHY camera restart requires closing the attached filter wheel",
            ));
        }
        self.sdk.prepare_pixels(&device.handle)?;
        let sensor = self.sdk.sensor(&device.handle)?;
        let caps = camera_caps(&self.sdk, &device.handle, &sensor, id);
        device.camera = Some(CameraLease {
            token,
            sensor,
            caps,
            bin: 1,
            target_c: None,
            exposure: None,
            video: None,
        });
        Ok(())
    }

    fn acquire_wheel(&mut self, id: &str, token: u64) -> DeviceResult<()> {
        let device = self
            .devices
            .get_mut(id)
            .ok_or_else(DeviceError::not_connected)?;
        if device.wheel.is_some() {
            return Err(DeviceError::busy("QHY filter wheel is already open"));
        }
        let slots = self
            .sdk
            .wheel_slots(&device.handle)
            .ok_or_else(|| DeviceError::not_supported("the attached QHY filter wheel"))?;
        device.wheel = Some(WheelLease {
            token,
            slots,
            target: None,
        });
        Ok(())
    }

    fn release(&mut self, id: &str, role: Role, token: u64) -> DeviceResult<()> {
        let mut result = Ok(());
        // A wheel that keeps the camera open must not leave it in the video mode.
        let mut leave_video = false;
        if let Some(device) = self.devices.get_mut(id) {
            match role {
                Role::Camera
                    if device
                        .camera
                        .as_ref()
                        .is_some_and(|camera| camera.token == token) =>
                {
                    let camera = device.camera.take();
                    if camera.as_ref().is_some_and(|camera| camera.video.is_some()) {
                        result = self.sdk.stop_live(&device.handle);
                        device.camera_uncertain = result.is_err();
                        leave_video = device.wheel.is_some();
                    }
                    if camera.is_some_and(|camera| camera.exposure.is_some()) {
                        result = self.sdk.abort(&device.handle);
                        device.camera_uncertain = result.is_err();
                    }
                }
                Role::Wheel
                    if device
                        .wheel
                        .as_ref()
                        .is_some_and(|wheel| wheel.token == token) =>
                {
                    device.wheel = None;
                }
                _ => {}
            }
        }
        if leave_video {
            result = result.and(self.reopen(id, false));
        }
        self.close_unused(id);
        result
    }

    /// Open the camera anew in the single-frame or the video mode. The SDK fixes the mode
    /// before the camera is initialized. Settings are kept.
    fn reopen(&mut self, id: &str, live: bool) -> DeviceResult<()> {
        let Device {
            handle,
            camera,
            wheel,
            camera_uncertain,
        } = self
            .devices
            .remove(id)
            .ok_or_else(DeviceError::not_connected)?;
        let settings =
            [GAIN, OFFSET, USB_LIMIT].map(|control| (control, self.sdk.get(&handle, control)));
        drop(handle);
        // A camera that does not open again is gone, and so are its leases.
        let handle = self.sdk.open(id)?;
        let ready = self.sdk.initialize(&handle, live).and_then(|()| {
            self.sdk.prepare_pixels(&handle)?;
            for (control, value) in settings {
                if let Some(value) = value {
                    self.sdk.set(&handle, control, value)?;
                }
            }
            Ok(())
        });
        self.devices.insert(
            id.to_owned(),
            Device {
                handle,
                camera,
                wheel,
                camera_uncertain,
            },
        );
        ready
    }

    fn camera(&mut self, id: &str, token: u64) -> DeviceResult<(&Sdk, &Handle, &mut CameraLease)> {
        let device = self
            .devices
            .get_mut(id)
            .ok_or_else(DeviceError::not_connected)?;
        let camera = device
            .camera
            .as_mut()
            .filter(|camera| camera.token == token)
            .ok_or_else(DeviceError::not_connected)?;
        Ok((&self.sdk, &device.handle, camera))
    }

    fn start_video(&mut self, id: &str, token: u64, request: StreamRequest) -> DeviceResult<()> {
        let (sdk, _, camera) = self.camera(id, token)?;
        if !sdk.has_live() {
            return Err(DeviceError::not_supported("QHY video mode"));
        }
        if camera.busy() {
            return Err(DeviceError::busy("a QHY exposure is already pending"));
        }
        // Checked before the camera is opened again.
        let region = binned_region(camera.sensor.area, camera.bin, request.subframe)?;
        let micros = request.duration.as_secs_f64() * 1_000_000.0;
        let started = self.reopen(id, true).and_then(|()| {
            let (sdk, handle, camera) = self.camera(id, token)?;
            sdk.set_shutter(handle, true)?;
            sdk.set(handle, EXPOSURE, micros)?;
            sdk.set_region(handle, camera.bin, region)?;
            sdk.start_live(handle)?;
            camera.video = Some(Video {
                region,
                duration: request.duration,
                pixels: None,
            });
            Ok(())
        });
        if started.is_err() {
            // The error of the start is the one to report.
            let _ = self.reopen(id, false);
        }
        started
    }

    fn stop_video(&mut self, id: &str, token: u64) -> DeviceResult<()> {
        let (sdk, handle, camera) = self.camera(id, token)?;
        if camera.video.take().is_none() {
            return Ok(());
        }
        let stopped = sdk.stop_live(handle);
        // The camera returns to single frames even when the stop failed.
        stopped.and(self.reopen(id, false))
    }

    fn close_unused(&mut self, id: &str) {
        if self
            .devices
            .get(id)
            .is_some_and(|device| device.camera.is_none() && device.wheel.is_none())
            && let Some(device) = self.devices.remove(id)
        {
            drop(device);
        }
    }
}

impl CameraLease {
    fn busy(&self) -> bool {
        self.exposure.is_some() || self.video.is_some()
    }

    fn poll_video(
        &mut self,
        sdk: &Sdk,
        handle: &Handle,
        pool: &FramePool,
        clock: &dyn Clock,
    ) -> DeviceResult<Option<RawFrame>> {
        let video = self
            .video
            .as_mut()
            .ok_or_else(|| DeviceError::new(ErrorKind::Conflict, "no QHY stream is running"))?;
        let (region, duration) = (video.region, video.duration);
        let kept = video.pixels.take();
        let (count, mut pixels) = if let Some(pixels) = kept {
            (region.width as usize * region.height as usize, pixels)
        } else {
            let (count, words) = frame_size(sdk, handle, region)?;
            (count, pool.acquire(words))
        };
        let Some(readout) = sdk.live_frame(handle, pixels.as_mut_slice())? else {
            video.pixels = Some(pixels);
            // This is the SDK's own thread: a short nap keeps the poll from spinning.
            std::thread::sleep(VIDEO_POLL);
            return Ok(None);
        };
        check_readout(&readout, region)?;
        pixels.truncate(count);
        let now = clock.now();
        let started = now.checked_sub(duration).unwrap_or(now);
        Ok(Some(raw_frame(self, region, pixels, started, duration)))
    }
}

impl Drop for Native {
    fn drop(&mut self) {
        for (_, device) in std::mem::take(&mut self.devices) {
            if device
                .camera
                .as_ref()
                .is_some_and(|camera| camera.video.is_some())
            {
                let _ = self.sdk.stop_live(&device.handle);
            }
            if device
                .camera
                .as_ref()
                .is_some_and(|camera| camera.exposure.is_some())
            {
                let _ = self.sdk.abort(&device.handle);
            }
            drop(device);
        }
    }
}

struct Lease {
    worker: Worker,
    id: Arc<str>,
    role: Role,
    token: u64,
    closed: bool,
}

impl Lease {
    async fn acquire(worker: &Worker, id: &Arc<str>, role: Role) -> DeviceResult<Self> {
        let token = NEXT_LEASE.fetch_add(1, Ordering::Relaxed);
        let lease = Self {
            worker: worker.clone(),
            id: id.clone(),
            role,
            token,
            closed: false,
        };
        let id = id.clone();
        worker
            .call(move |native| native.acquire(&id, role, token))
            .await?;
        Ok(lease)
    }

    async fn release(mut self) -> DeviceResult<()> {
        let (id, role, token) = (self.id.clone(), self.role, self.token);
        let result = self
            .worker
            .call(move |native| native.release(&id, role, token))
            .await;
        self.closed = true;
        result
    }

    async fn camera<R: Send + 'static>(
        &self,
        action: impl FnOnce(&Sdk, &Handle, &mut CameraLease) -> DeviceResult<R> + Send + 'static,
    ) -> DeviceResult<R> {
        let (id, token) = (self.id.clone(), self.token);
        self.worker
            .call(move |native| {
                let device = native
                    .devices
                    .get_mut(id.as_ref())
                    .ok_or_else(DeviceError::not_connected)?;
                let camera = device
                    .camera
                    .as_mut()
                    .filter(|camera| camera.token == token)
                    .ok_or_else(DeviceError::not_connected)?;
                action(&native.sdk, &device.handle, camera)
            })
            .await
    }

    async fn wheel<R: Send + 'static>(
        &self,
        action: impl FnOnce(&Sdk, &Handle, &mut WheelLease) -> DeviceResult<R> + Send + 'static,
    ) -> DeviceResult<R> {
        let (id, token) = (self.id.clone(), self.token);
        self.worker
            .call(move |native| {
                let device = native
                    .devices
                    .get_mut(id.as_ref())
                    .ok_or_else(DeviceError::not_connected)?;
                let wheel = device
                    .wheel
                    .as_mut()
                    .filter(|wheel| wheel.token == token)
                    .ok_or_else(DeviceError::not_connected)?;
                action(&native.sdk, &device.handle, wheel)
            })
            .await
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        if !self.closed
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            let (worker, id, role, token) =
                (self.worker.clone(), self.id.clone(), self.role, self.token);
            runtime.spawn(async move {
                let _ = worker
                    .call(move |native| native.release(&id, role, token))
                    .await;
            });
        }
    }
}

pub(crate) struct Camera {
    worker: Worker,
    id: Arc<str>,
    clock: Arc<dyn Clock>,
    lease: Option<Lease>,
    video: VideoFrames,
}

impl Camera {
    pub(crate) fn new(worker: Worker, id: String, clock: Arc<dyn Clock>) -> Self {
        Self {
            worker,
            id: id.into(),
            clock,
            lease: None,
            video: VideoFrames::default(),
        }
    }

    fn connected(&self) -> DeviceResult<&Lease> {
        self.lease.as_ref().ok_or_else(DeviceError::not_connected)
    }

    async fn set_control(&self, control: u32, value: i32) -> DeviceResult<()> {
        self.connected()?
            .camera(move |sdk, handle, _camera| {
                let (min, max) = sdk
                    .range(handle, control)
                    .ok_or_else(|| DeviceError::not_supported("QHY control"))?;
                let value = f64::from(value);
                if !(min..=max).contains(&value) {
                    return Err(DeviceError::invalid(
                        "QHY setting is outside the camera limits",
                    ));
                }
                sdk.set(handle, control, value)
            })
            .await
    }
}

impl CameraDriver for Camera {
    async fn connect(&mut self) -> DeviceResult<()> {
        if self.lease.is_none() {
            self.lease = Some(Lease::acquire(&self.worker, &self.id, Role::Camera).await?);
        }
        Ok(())
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.video.clear();
        match self.lease.take() {
            Some(lease) => lease.release().await,
            None => Ok(()),
        }
    }

    async fn capabilities(&mut self) -> DeviceResult<CameraCaps> {
        self.connected()?
            .camera(|_, _, camera| Ok(camera.caps.clone()))
            .await
    }

    async fn status(&mut self) -> DeviceResult<CameraStatus> {
        self.connected()?
            .camera(|sdk, handle, camera| {
                if let Some(target) = camera.target_c {
                    sdk.set_temperature(handle, target)?;
                }
                let temperature_c = sdk.get(handle, TEMPERATURE);
                let cooler_power_pct = sdk
                    .get(handle, COOLER_POWER)
                    .map(|pwm| (pwm / 255.0 * 100.0).clamp(0.0, 100.0));
                Ok(CameraStatus {
                    temperature_c,
                    cooler_on: camera.target_c.is_some()
                        || cooler_power_pct.is_some_and(|power| power > 0.0),
                    cooler_power_pct,
                    target_temperature_c: camera.target_c,
                    at_target_temperature: temperature_c
                        .zip(camera.target_c)
                        .is_some_and(|(actual, target)| (actual - target).abs() <= 0.5),
                    gain: sdk.get(handle, GAIN).map(|value| value as i32),
                    offset: sdk.get(handle, OFFSET).map(|value| value as i32),
                    usb_limit: sdk.get(handle, USB_LIMIT).map(|value| value as i32),
                    binning: camera.bin,
                    ..CameraStatus::default()
                })
            })
            .await
    }

    async fn start_exposure(&mut self, req: &ExposureRequest) -> DeviceResult<()> {
        let request = *req;
        let clock = self.clock.clone();
        self.connected()?
            .camera(move |sdk, handle, camera| {
                if camera.busy() {
                    return Err(DeviceError::busy("a QHY exposure is already pending"));
                }
                let request = request.at_least(camera.caps.exposure_min_s);
                let seconds = request.duration.as_secs_f64();
                if !(camera.caps.exposure_min_s..=camera.caps.exposure_max_s).contains(&seconds) {
                    return Err(DeviceError::invalid(
                        "QHY exposure duration is outside the camera limits",
                    ));
                }
                let region = binned_region(camera.sensor.area, camera.bin, request.subframe)?;
                sdk.set_shutter(handle, request.light)?;
                sdk.set(handle, EXPOSURE, seconds * 1_000_000.0)?;
                sdk.set_region(handle, camera.bin, region)?;
                let deadline = Instant::now()
                    .checked_add(request.duration.saturating_add(EXPOSURE_GRACE))
                    .ok_or_else(|| {
                        DeviceError::invalid("QHY exposure deadline exceeds the clock range")
                    })?;
                let started = clock.now();
                let direct = sdk.start(handle)?;
                camera.exposure = Some(Exposure {
                    region,
                    started,
                    duration: request.duration,
                    direct,
                    deadline,
                });
                Ok(())
            })
            .await
    }

    async fn image_ready(&mut self) -> DeviceResult<bool> {
        self.connected()?
            .camera(|sdk, handle, camera| {
                let exposure = camera
                    .exposure
                    .as_ref()
                    .ok_or_else(|| DeviceError::invalid("no QHY exposure is pending"))?;
                if Instant::now() >= exposure.deadline {
                    sdk.abort(handle)?;
                    camera.exposure = None;
                    return Err(DeviceError::new(
                        ErrorKind::Timeout,
                        "QHY exposure did not finish",
                    ));
                }
                Ok(exposure.direct || sdk.remaining(handle)? == 0)
            })
            .await
    }

    async fn download(&mut self, pool: &FramePool) -> DeviceResult<RawFrame> {
        let pool = pool.clone();
        self.connected()?
            .camera(move |sdk, handle, camera| {
                let exposure = camera
                    .exposure
                    .as_ref()
                    .ok_or_else(|| DeviceError::invalid("no QHY exposure is pending"))?;
                if !exposure.direct && sdk.remaining(handle)? != 0 {
                    return Err(DeviceError::busy("QHY exposure is still active"));
                }
                let image = read_image(sdk, handle, camera, &pool);
                if image.is_ok() || sdk.abort(handle).is_ok() {
                    camera.exposure = None;
                }
                image
            })
            .await
    }

    async fn abort_exposure(&mut self) -> DeviceResult<()> {
        self.connected()?
            .camera(|sdk, handle, camera| {
                if camera.exposure.is_some() {
                    sdk.abort(handle)?;
                    camera.exposure = None;
                }
                Ok(())
            })
            .await
    }

    async fn start_stream(&mut self, request: &StreamRequest) -> DeviceResult<()> {
        let request = *request;
        let lease = self.connected()?;
        let (id, token) = (lease.id.clone(), lease.token);
        lease
            .worker
            .call(move |native| native.start_video(&id, token, request))
            .await
    }

    async fn next_stream_frame(&mut self, pool: &FramePool) -> DeviceResult<RawFrame> {
        let lease = self.lease.as_ref().ok_or_else(DeviceError::not_connected)?;
        let (pool, clock) = (pool.clone(), self.clock.clone());
        self.video
            .next(|| {
                let (pool, clock) = (pool.clone(), clock.clone());
                let (id, token) = (lease.id.clone(), lease.token);
                lease.worker.start(move |native| {
                    let (sdk, handle, camera) = native.camera(&id, token)?;
                    camera.poll_video(sdk, handle, &pool, clock.as_ref())
                })
            })
            .await
    }

    async fn stop_stream(&mut self) -> DeviceResult<()> {
        self.video.clear();
        let lease = self.connected()?;
        let (id, token) = (lease.id.clone(), lease.token);
        lease
            .worker
            .call(move |native| native.stop_video(&id, token))
            .await
    }

    async fn set_gain(&mut self, gain: i32) -> DeviceResult<()> {
        self.set_control(GAIN, gain).await
    }

    async fn set_offset(&mut self, offset: i32) -> DeviceResult<()> {
        self.set_control(OFFSET, offset).await
    }

    async fn set_usb_limit(&mut self, limit: i32) -> DeviceResult<()> {
        self.set_control(USB_LIMIT, limit).await
    }

    async fn set_binning(&mut self, bin: u8) -> DeviceResult<()> {
        self.connected()?
            .camera(move |_, _, camera| {
                if camera.busy() {
                    return Err(DeviceError::busy("a QHY exposure is active"));
                }
                if !camera.caps.binning_modes.contains(&bin) {
                    return Err(DeviceError::invalid("unsupported QHY binning factor"));
                }
                camera.bin = bin;
                Ok(())
            })
            .await
    }

    async fn set_cooler(&mut self, on: bool) -> DeviceResult<()> {
        self.connected()?
            .camera(move |sdk, handle, camera| {
                if !sdk.can_cool(handle) {
                    return Err(DeviceError::not_supported("QHY cooling"));
                }
                if on {
                    let target = camera
                        .target_c
                        .or_else(|| sdk.get(handle, TEMPERATURE))
                        .ok_or_else(|| DeviceError::not_supported("QHY temperature readback"))?;
                    sdk.set_temperature(handle, target)?;
                    camera.target_c = Some(target);
                } else {
                    sdk.set(handle, MANUAL_PWM, 0.0)?;
                    camera.target_c = None;
                }
                Ok(())
            })
            .await
    }

    async fn set_target_temperature(&mut self, celsius: f64) -> DeviceResult<()> {
        if !celsius.is_finite() {
            return Err(DeviceError::invalid("QHY set point must be finite"));
        }
        self.connected()?
            .camera(move |sdk, handle, camera| {
                sdk.set_temperature(handle, celsius)?;
                camera.target_c = Some(celsius);
                Ok(())
            })
            .await
    }
}

fn camera_caps(sdk: &Sdk, handle: &Handle, sensor: &Sensor, id: &str) -> CameraCaps {
    let bins = std::iter::once(1)
        .chain(BIN_MODES.into_iter().filter_map(|(factor, control)| {
            (sdk.control_flag(handle, control) == 0).then_some(factor)
        }))
        .collect::<Vec<_>>();
    let (exposure_min_s, exposure_max_s) = sdk
        .range(handle, EXPOSURE)
        .map_or((0.0, 3600.0), |(min, max)| {
            (min / 1_000_000.0, max / 1_000_000.0)
        });
    CameraCaps {
        width: sensor.area.width,
        height: sensor.area.height,
        pixel_size_um: sensor.pixel_um,
        bit_depth: sensor.bit_depth,
        sensor_type: match sdk.control_flag(handle, COLOR) {
            1 => SensorType::Gbrg,
            2 => SensorType::Grbg,
            3 => SensorType::Bggr,
            4 => SensorType::Rggb,
            _ => SensorType::Monochrome,
        },
        max_bin: bins.last().copied().unwrap_or(1),
        binning_modes: bins,
        has_shutter: sdk.has_shutter(handle),
        can_set_temperature: sdk.can_cool(handle),
        gain: control_range(sdk, handle, GAIN),
        offset: control_range(sdk, handle, OFFSET),
        usb_limit: control_range(sdk, handle, USB_LIMIT),
        can_subframe: true,
        exposure_min_s,
        exposure_max_s,
        sensor_name: sdk.model(id).unwrap_or_default(),
        ..CameraCaps::default()
    }
}

fn control_range(sdk: &Sdk, handle: &Handle, control: u32) -> RangeCaps {
    sdk.range(handle, control)
        .map_or_else(RangeCaps::default, |(min, max)| RangeCaps {
            can_set: true,
            min: min.ceil() as i32,
            max: max.floor() as i32,
            default: sdk.get(handle, control).unwrap_or_default() as i32,
            presets: Vec::new(),
        })
}

fn binned_region(area: Region, bin: u8, request: Option<SubFrame>) -> DeviceResult<Region> {
    let bin = u32::from(bin);
    let invalid = || DeviceError::invalid("QHY acquisition region is outside the sensor");
    if bin == 0 {
        return Err(invalid());
    }
    let (width, height) = (area.width / bin, area.height / bin);
    let request = request.unwrap_or(SubFrame {
        x: 0,
        y: 0,
        width,
        height,
    });
    if request.width == 0
        || request.height == 0
        || request
            .x
            .checked_add(request.width)
            .is_none_or(|end| end > width)
        || request
            .y
            .checked_add(request.height)
            .is_none_or(|end| end > height)
    {
        return Err(invalid());
    }
    Ok(Region {
        x: area.x / bin + request.x,
        y: area.y / bin + request.y,
        width: request.width,
        height: request.height,
    })
}

fn read_image(
    sdk: &Sdk,
    handle: &Handle,
    camera: &CameraLease,
    pool: &FramePool,
) -> DeviceResult<RawFrame> {
    let exposure = camera
        .exposure
        .as_ref()
        .ok_or_else(|| DeviceError::invalid("no QHY exposure is pending"))?;
    let region = exposure.region;
    let (count, words) = frame_size(sdk, handle, region)?;
    let mut pixels = pool.acquire(words);
    let readout = sdk.read_frame(handle, pixels.as_mut_slice())?;
    check_readout(&readout, region)?;
    pixels.truncate(count);
    Ok(raw_frame(
        camera,
        region,
        pixels,
        exposure.started,
        exposure.duration,
    ))
}

/// Pixels of a region and the pixels the SDK wants a buffer for.
fn frame_size(sdk: &Sdk, handle: &Handle, region: Region) -> DeviceResult<(usize, usize)> {
    let count = (region.width as usize)
        .checked_mul(region.height as usize)
        .filter(|count| *count > 0 && *count <= MAX_FRAME_BYTES / 2)
        .ok_or_else(|| {
            DeviceError::new(
                ErrorKind::Driver,
                "QHY image dimensions exceed the frame budget",
            )
        })?;
    let bytes = sdk.memory_bytes(handle)?;
    if !(count * 2..=MAX_FRAME_BYTES).contains(&bytes) {
        return Err(DeviceError::new(
            ErrorKind::Driver,
            "QHY memory length does not match a supported frame",
        ));
    }
    Ok((count, bytes.div_ceil(2)))
}

fn check_readout(readout: &Readout, region: Region) -> DeviceResult<()> {
    if readout.width != region.width
        || readout.height != region.height
        || readout.bits != 16
        || readout.channels != 1
    {
        return Err(DeviceError::new(
            ErrorKind::Driver,
            "QHY returned an unexpected image geometry or format",
        ));
    }
    Ok(())
}

#[cfg_attr(target_endian = "little", allow(unused_mut))]
fn raw_frame(
    camera: &CameraLease,
    region: Region,
    mut pixels: PixelsMut,
    exposure_start: Timestamp,
    exposure_duration: Duration,
) -> RawFrame {
    #[cfg(target_endian = "big")]
    for pixel in pixels.as_mut_slice() {
        *pixel = u16::from_le(*pixel);
    }
    RawFrame {
        width: region.width,
        height: region.height,
        bit_depth: camera.caps.bit_depth,
        pixels: pixels.freeze(),
        sensor_type: if camera.bin == 1 {
            camera.caps.sensor_type
        } else {
            SensorType::Monochrome
        },
        bayer_offset: ((region.x & 1) as u8, (region.y & 1) as u8),
        exposure_start,
        exposure_duration,
    }
}

pub(crate) struct FilterWheel {
    worker: Worker,
    id: Arc<str>,
    lease: Option<Lease>,
}

impl FilterWheel {
    pub(crate) fn new(worker: Worker, id: String) -> Self {
        Self {
            worker,
            id: id.into(),
            lease: None,
        }
    }

    fn connected(&self) -> DeviceResult<&Lease> {
        self.lease.as_ref().ok_or_else(DeviceError::not_connected)
    }
}

impl FilterWheelDriver for FilterWheel {
    async fn connect(&mut self) -> DeviceResult<()> {
        if self.lease.is_none() {
            self.lease = Some(Lease::acquire(&self.worker, &self.id, Role::Wheel).await?);
        }
        Ok(())
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        match self.lease.take() {
            Some(lease) => lease.release().await,
            None => Ok(()),
        }
    }

    async fn capabilities(&mut self) -> DeviceResult<FilterWheelCaps> {
        self.connected()?
            .wheel(|_, _, wheel| {
                Ok(FilterWheelCaps {
                    names: (0..wheel.slots).map(filter_name).collect(),
                    focus_offsets: Vec::new(),
                })
            })
            .await
    }

    async fn status(&mut self) -> DeviceResult<FilterWheelStatus> {
        self.connected()?
            .wheel(|sdk, handle, wheel| {
                let current = sdk.wheel_position(handle)?;
                if current.is_some_and(|slot| slot >= wheel.slots) {
                    return Err(DeviceError::new(
                        ErrorKind::Driver,
                        "QHY filter position is outside the wheel",
                    ));
                }
                if let Some((target, deadline)) = wheel.target {
                    if current == Some(target) {
                        wheel.target = None;
                    } else if Instant::now() >= deadline {
                        wheel.target = None;
                        return Err(DeviceError::new(
                            ErrorKind::Timeout,
                            "QHY filter wheel did not reach its target",
                        ));
                    } else {
                        return Ok(FilterWheelStatus {
                            moving: true,
                            ..FilterWheelStatus::default()
                        });
                    }
                }
                Ok(FilterWheelStatus {
                    slot: current,
                    filter_name: current.map(filter_name),
                    moving: current.is_none(),
                })
            })
            .await
    }

    async fn set_slot(&mut self, slot: u16) -> DeviceResult<()> {
        self.connected()?
            .wheel(move |sdk, handle, wheel| {
                if slot >= wheel.slots {
                    return Err(DeviceError::invalid(
                        "requested QHY filter slot is outside the wheel",
                    ));
                }
                sdk.move_wheel(handle, slot)?;
                wheel.target = Some((slot, Instant::now() + WHEEL_TIMEOUT));
                Ok(())
            })
            .await
    }
}

fn filter_name(slot: u16) -> String {
    format!("Filter {}", slot + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interprets_binned_roi_relative_to_effective_area() {
        let effective = Region {
            x: 12,
            y: 8,
            width: 512,
            height: 256,
        };
        let area = binned_region(
            effective,
            2,
            Some(SubFrame {
                x: 10,
                y: 20,
                width: 40,
                height: 60,
            }),
        )
        .unwrap();
        assert_eq!((area.x, area.y, area.width, area.height), (16, 24, 40, 60));
        assert!(
            binned_region(
                effective,
                2,
                Some(SubFrame {
                    x: 240,
                    y: 20,
                    width: 40,
                    height: 60
                })
            )
            .is_err()
        );
    }
}

#[cfg(test)]
mod video_tests {
    use super::*;
    use crate::native::fake;
    use ferrosky_core::clock::SystemClock;

    fn native() -> Native {
        let sdk = fake::sdk();
        let handle = sdk.open("cam").unwrap();
        sdk.initialize(&handle, false).unwrap();
        let area = Region {
            x: 0,
            y: 0,
            width: 64,
            height: 32,
        };
        let camera = CameraLease {
            token: 1,
            sensor: Sensor {
                area,
                pixel_um: 2.9,
                bit_depth: 12,
            },
            caps: CameraCaps::default(),
            bin: 1,
            target_c: None,
            exposure: None,
            video: None,
        };
        let device = Device {
            handle,
            camera: Some(camera),
            wheel: None,
            camera_uncertain: false,
        };
        Native {
            sdk,
            devices: BTreeMap::from([("cam".to_owned(), device)]),
            _sdk_lifetime: SDK_LIFETIME.lock(),
        }
    }

    #[test]
    fn video_keeps_the_settings_and_returns_to_single_frames() {
        let pool = FramePool::new(1);
        let mut native = native();
        fake::PARAMS.with_borrow_mut(|params| params[GAIN as usize] = 30.0);
        let request = StreamRequest {
            duration: Duration::from_millis(5),
            subframe: Some(SubFrame {
                x: 2,
                y: 4,
                width: 8,
                height: 2,
            }),
            gain: None,
            offset: None,
            usb_limit: None,
            binning: None,
        };
        native.start_video("cam", 1, request).unwrap();
        assert_eq!(fake::MODE.get(), 1);
        assert_eq!(
            fake::PARAMS.with_borrow(|params| params[GAIN as usize]),
            30.0
        );
        let poll = |native: &mut Native| {
            let (sdk, handle, camera) = native.camera("cam", 1)?;
            camera.poll_video(sdk, handle, &pool, &SystemClock)
        };
        assert!(poll(&mut native).unwrap().is_none());
        let frame = poll(&mut native).unwrap().unwrap();
        assert_eq!((frame.width, frame.height), (8, 2));
        native.stop_video("cam", 1).unwrap();
        assert_eq!(fake::MODE.get(), 0);
        assert!(poll(&mut native).is_err());
    }
}
