// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2025-2026 Nico Trost <nico.trost57@gmail.com> and the PI.N.S. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.INDI/Devices/INDICamera.cs

//! INDI camera and secondary guide sensor equipment drivers.

use std::net::SocketAddr;
use std::time::Duration;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::frame::{FramePool, RawFrame, SensorType};
use ferrosky_equipment::properties::DeviceProperty;
use ferrosky_equipment::{
    CameraCaps, CameraDriver, CameraStatus, ExposureRequest, GuideDirection, RangeCaps, SubFrame,
};
use jiff::{Timestamp, civil::DateTime, tz::TimeZone};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep, sleep_until, timeout};

use crate::blob::{BlobConnectError, BlobConnection};
use crate::capture::{CameraChannel, ExposureImage};
use crate::client::{ClientError, ControlClient, DeviceUse, Snapshot};
use crate::connection::TransportSettings;
use crate::equipment_properties::{plan_writes, properties};
use crate::property::{
    MemberDefinition, MemberValue, Permission, PropertyKey, PropertyState, PropertyStore,
};
use crate::recovery::{Generation, OperationError};
use crate::session::WriteError;

const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const IMAGE_GRACE: Duration = Duration::from_secs(30);
const ABORT_GRACE: Duration = Duration::from_millis(500);
const POLL: Duration = Duration::from_millis(50);
const MAX_BLOB_BYTES: usize = 128 * 1024 * 1024;
const MAX_WIRE_BYTES: usize = 180 * 1024 * 1024;
const TEMPERATURE: Pair = ("CCD_TEMPERATURE", "CCD_TEMPERATURE_VALUE");
const GAIN: &[Pair] = &[("CCD_GAIN", "GAIN"), ("CCD_CONTROLS", "Gain")];
const OFFSET: &[Pair] = &[
    ("CCD_OFFSET", "OFFSET"),
    ("CCD_CONTROLS", "Offset"),
    ("CCD_CONTROLS", "Brightness"),
];
const USB_LIMIT: &[Pair] = &[
    ("CCD_CONTROLS", "Speed"),
    ("CCD_CONTROLS", "BandWidth"),
    ("CCD_CONTROLS", "USBLimit"),
    ("CCD_CONTROLS", "USB Traffic"),
];
const DEW: Pair = ("CCD_CONTROLS", "AntiDewHeater");
const READOUT_MODE: &str = "TC_CONVERSION_GAIN";
const GUIDE_NS: &str = "TELESCOPE_TIMED_GUIDE_NS";
const GUIDE_WE: &str = "TELESCOPE_TIMED_GUIDE_WE";

type Pair = (&'static str, &'static str);
type FrameValues = [(&'static str, MemberValue); 4];

#[derive(Clone, Copy)]
struct SensorVectors {
    info: &'static str,
    width: &'static str,
    height: &'static str,
    pixel_size: &'static str,
    bit_depth: &'static str,
    exposure: Pair,
    binning: &'static str,
    frame: &'static str,
    frame_type: &'static str,
    abort: &'static str,
}

const PRIMARY: SensorVectors = SensorVectors {
    info: "CCD_INFO",
    width: "CCD_MAX_X",
    height: "CCD_MAX_Y",
    pixel_size: "CCD_PIXEL_SIZE",
    bit_depth: "CCD_BITSPERPIXEL",
    exposure: ("CCD_EXPOSURE", "CCD_EXPOSURE_VALUE"),
    binning: "CCD_BINNING",
    frame: "CCD_FRAME",
    frame_type: "CCD_FRAME_TYPE",
    abort: "CCD_ABORT_EXPOSURE",
};

const GUIDE: SensorVectors = SensorVectors {
    info: "GUIDER_INFO",
    width: "GUIDER_MAX_X",
    height: "GUIDER_MAX_Y",
    pixel_size: "GUIDER_PIXEL_SIZE",
    bit_depth: "GUIDER_BITSPERPIXEL",
    exposure: ("GUIDER_EXPOSURE", "GUIDER_EXPOSURE_VALUE"),
    binning: "GUIDER_BINNING",
    frame: "GUIDER_FRAME",
    frame_type: "GUIDER_FRAME_TYPE",
    abort: "GUIDER_ABORT_EXPOSURE",
};

/// Camera driver for one sensor channel on a shared INDI control connection.
///
/// Each exposure opens a new image stream. After an abort the driver also waits for
/// buffered data to clear and uses advertised timestamps to reject stale images.
/// An INDI driver that supplies neither exposure IDs nor usable timestamps can still
/// send an indistinguishable late image after that delay.
pub struct IndiCamera {
    control: ControlClient,
    address: SocketAddr,
    device: String,
    channel: CameraChannel,
    vectors: SensorVectors,
    pool: FramePool,
    transport: Option<TransportSettings>,
    generation: Option<Generation>,
    pending: Option<PendingImage>,
    last_image: Option<Timestamp>,
    last_abort: Option<Instant>,
    target_c: Option<f64>,
    used: Option<DeviceUse>,
}

struct ImageTask(JoinHandle<DeviceResult<RawFrame>>);

enum PendingImage {
    Receiving(ImageTask),
    Ready(RawFrame),
}

impl Drop for ImageTask {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl IndiCamera {
    /// Creates a disconnected camera using the equipment actor's shared frame pool.
    #[must_use]
    pub fn new(
        control: ControlClient,
        address: SocketAddr,
        device: String,
        channel: CameraChannel,
        frame_pool: FramePool,
    ) -> Self {
        Self {
            control,
            address,
            device,
            channel,
            vectors: match channel {
                CameraChannel::Primary => PRIMARY,
                CameraChannel::Guide => GUIDE,
            },
            pool: frame_pool,
            transport: None,
            generation: None,
            pending: None,
            last_image: None,
            last_abort: None,
            target_c: None,
            used: None,
        }
    }

    /// Selects the transport configuration to apply before connecting the device.
    #[must_use]
    pub fn with_transport(mut self, settings: TransportSettings) -> Self {
        self.transport = Some(settings);
        self
    }

    async fn snapshot(&self) -> DeviceResult<Snapshot> {
        self.control
            .snapshot(Some(&self.device))
            .await
            .map_err(control_error)?
            .ok_or_else(disconnected)
    }

    async fn connected_snapshot(&self) -> DeviceResult<Snapshot> {
        let generation = self.generation.ok_or_else(DeviceError::not_connected)?;
        let snapshot = self.snapshot().await?;
        if snapshot.generation == generation
            && self.view(&snapshot).switch(("CONNECTION", "CONNECT"))
        {
            Ok(snapshot)
        } else {
            Err(disconnected())
        }
    }

    async fn wait_for_snapshot(
        &self,
        generation: Option<Generation>,
        ready: impl Fn(View<'_>) -> bool + Send,
    ) -> DeviceResult<Snapshot> {
        timeout(CONNECT_TIMEOUT, async {
            loop {
                let snapshot = self.snapshot().await?;
                if generation.is_some_and(|generation| generation != snapshot.generation) {
                    return Err(disconnected());
                }
                if ready(self.view(&snapshot)) {
                    return Ok(snapshot);
                }
                sleep(POLL).await;
            }
        })
        .await
        .map_err(|_| timed_out("camera properties were not advertised"))?
    }

    fn view<'a>(&'a self, snapshot: &'a Snapshot) -> View<'a> {
        View {
            store: &snapshot.properties,
            device: &self.device,
            vectors: self.vectors,
        }
    }

    async fn write(
        &self,
        snapshot: &Snapshot,
        name: &str,
        values: impl IntoIterator<Item = (impl Into<String>, MemberValue)> + Send,
    ) -> DeviceResult<()> {
        let values = values
            .into_iter()
            .map(|(name, value)| (name.into(), value))
            .collect();
        self.control
            .write_property(
                snapshot.generation,
                PropertyKey {
                    device: self.device.clone(),
                    name: name.to_owned(),
                },
                values,
                WRITE_TIMEOUT,
            )
            .await
            .map_err(control_error)
    }

    async fn number(&self, candidates: &[Pair], value: f64) -> DeviceResult<()> {
        let snapshot = self.connected_snapshot().await?;
        let (vector, member) = self
            .view(&snapshot)
            .writable_number(candidates)
            .ok_or_else(|| DeviceError::not_supported("INDI camera numeric control"))?;
        self.write(&snapshot, vector, [(member, MemberValue::Number(value))])
            .await
    }

    async fn select(
        &self,
        snapshot: &Snapshot,
        name: &str,
        member: &str,
        required: bool,
    ) -> DeviceResult<()> {
        let view = self.view(snapshot);
        if view.readable(name) && view.switch((name, member)) {
            return Ok(());
        }
        if view.member((name, member)).is_some() {
            self.write(snapshot, name, [(member, MemberValue::Switch(true))])
                .await
        } else if required {
            Err(DeviceError::not_supported(name))
        } else {
            Ok(())
        }
    }

    async fn prepare_frame(
        &self,
        snapshot: &Snapshot,
        request: &ExposureRequest,
    ) -> DeviceResult<()> {
        let view = self.view(snapshot);
        if let Some(values) = view.frame_values(request.subframe)? {
            self.write(snapshot, self.vectors.frame, values).await?;
        }
        let frame_type = if request.light {
            "FRAME_LIGHT"
        } else {
            "FRAME_DARK"
        };
        self.select(
            snapshot,
            self.vectors.frame_type,
            frame_type,
            !request.light,
        )
        .await?;
        if view.switch(("UPLOAD_MODE", "UPLOAD_LOCAL")) {
            self.select(snapshot, "UPLOAD_MODE", "UPLOAD_CLIENT", true)
                .await?;
        }
        self.select(snapshot, "CCD_TRANSFER_FORMAT", "FORMAT_FITS", false)
            .await?;
        // Compressed frames arrive as an fpack file instead of plain FITS.
        self.select(snapshot, "CCD_COMPRESSION", "INDI_DISABLED", false)
            .await
    }

    fn start_image(
        &self,
        connection: BlobConnection,
        duration: Duration,
        aborted_exposure: Option<Timestamp>,
    ) -> ImageTask {
        let fence = self
            .last_image
            .max(aborted_exposure)
            .and_then(|time| time.checked_add(Duration::from_nanos(1)).ok());
        let receiver = ExposureImage::new(self.device.clone(), self.channel, None, 0, fence);
        let pool = self.pool.clone();
        ImageTask(tokio::spawn(receive_image(
            connection, receiver, pool, duration,
        )))
    }
}

impl CameraDriver for IndiCamera {
    async fn connect(&mut self) -> DeviceResult<()> {
        if self.generation.is_some() && self.connected_snapshot().await.is_ok() {
            return Ok(());
        }
        self.pending = None;
        self.generation = None;
        self.last_image = None;
        self.last_abort = None;
        self.target_c = None;
        let snapshot = self
            .wait_for_snapshot(None, |view| {
                view.member(("CONNECTION", "CONNECT")).is_some()
            })
            .await?;
        self.used = Some(self.control.use_device(&self.device));
        let already_connected = self.view(&snapshot).switch(("CONNECTION", "CONNECT"));
        if !already_connected {
            if let Some(settings) = &self.transport {
                self.control
                    .configure_transport(
                        snapshot.generation,
                        self.device.clone(),
                        settings.clone(),
                        WRITE_TIMEOUT,
                    )
                    .await
                    .map_err(control_error)?;
            }
            self.select(&snapshot, "CONNECTION", "CONNECT", true)
                .await?;
        }
        let ready = async {
            self.wait_for_snapshot(Some(snapshot.generation), |view| {
                view.switch(("CONNECTION", "CONNECT"))
                    && view.dimensions().is_some()
                    && view.member(view.vectors.exposure).is_some()
            })
            .await?;
            self.control
                .settle(snapshot.generation, &self.device)
                .await
                .map_err(control_error)
        }
        .await;
        if let Err(error) = ready {
            let last = self.used.take().is_none_or(DeviceUse::release);
            if !already_connected && last {
                let _ = self
                    .select(&snapshot, "CONNECTION", "DISCONNECT", true)
                    .await;
            }
            return Err(error);
        }
        self.generation = Some(snapshot.generation);
        Ok(())
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.pending = None;
        self.last_image = None;
        let last = self.used.take().is_none_or(DeviceUse::release);
        let Some(generation) = self.generation.take().filter(|_| last) else {
            return Ok(());
        };
        let snapshot = self.snapshot().await?;
        if snapshot.generation == generation {
            self.select(&snapshot, "CONNECTION", "DISCONNECT", true)
                .await?;
        }
        Ok(())
    }

    async fn capabilities(&mut self) -> DeviceResult<CameraCaps> {
        let snapshot = self.connected_snapshot().await?;
        self.view(&snapshot).capabilities()
    }

    async fn status(&mut self) -> DeviceResult<CameraStatus> {
        let snapshot = match self.connected_snapshot().await {
            Ok(snapshot) => snapshot,
            Err(error) => {
                self.pending = None;
                return Err(error);
            }
        };
        Ok(self.view(&snapshot).status(self.target_c))
    }

    async fn start_exposure(&mut self, request: &ExposureRequest) -> DeviceResult<()> {
        if self.pending.is_some() {
            return Err(DeviceError::busy("an INDI exposure is already pending"));
        }
        if let Some(aborted) = self.last_abort {
            sleep_until(aborted + ABORT_GRACE).await;
        }
        let snapshot = self.connected_snapshot().await?;
        let caps = self.view(&snapshot).capabilities()?;
        let duration = request.at_least(caps.exposure_min_s).duration;
        let seconds = duration.as_secs_f64();
        if seconds < caps.exposure_min_s || seconds > caps.exposure_max_s {
            return Err(DeviceError::invalid(
                "exposure duration is outside the INDI camera limits",
            ));
        }
        self.prepare_frame(&snapshot, request).await?;
        let connection = BlobConnection::connect(
            self.address,
            self.device.clone(),
            MAX_WIRE_BYTES,
            MAX_BLOB_BYTES,
            WRITE_TIMEOUT,
        )
        .await
        .map_err(blob_connect_error)?;
        let aborted_exposure = if self.last_abort.is_some() {
            let current = self.connected_snapshot().await?;
            let view = self.view(&current);
            view.timestamp(self.vectors.exposure.0)
                .max(view.timestamp(self.vectors.abort))
        } else {
            None
        };
        let task = self.start_image(connection, duration, aborted_exposure);
        let (vector, member) = self.vectors.exposure;
        if let Err(error) = self
            .write(&snapshot, vector, [(member, MemberValue::Number(seconds))])
            .await
        {
            self.last_abort = Some(Instant::now());
            return Err(error);
        }
        self.pending = Some(PendingImage::Receiving(task));
        self.last_abort = None;
        Ok(())
    }

    async fn image_ready(&mut self) -> DeviceResult<bool> {
        let snapshot = match self.connected_snapshot().await {
            Ok(snapshot) => snapshot,
            Err(error) => {
                self.pending = None;
                return Err(error);
            }
        };
        if self.view(&snapshot).state(self.vectors.exposure.0) == Some(PropertyState::Alert) {
            self.pending = None;
            self.last_abort = Some(Instant::now());
            return Err(DeviceError::new(
                ErrorKind::Driver,
                "INDI camera reported an exposure alert",
            ));
        }
        let Some(pending) = self.pending.take() else {
            return Err(DeviceError::invalid("no INDI exposure is pending"));
        };
        let result = match pending {
            PendingImage::Receiving(mut task) if task.0.is_finished() => {
                let frame = (&mut task.0)
                    .await
                    .map_err(|error| {
                        DeviceError::new(ErrorKind::Internal, "INDI image task stopped")
                            .with_source(error)
                    })
                    .flatten();
                match frame {
                    Ok(frame) => PendingImage::Ready(frame),
                    Err(error) => {
                        self.last_abort = Some(Instant::now());
                        return Err(error);
                    }
                }
            }
            pending => pending,
        };
        let ready = matches!(result, PendingImage::Ready(_));
        self.pending = Some(result);
        Ok(ready)
    }

    async fn download(&mut self, _pool: &FramePool) -> DeviceResult<RawFrame> {
        if !self.image_ready().await? {
            return Err(DeviceError::busy("the INDI image is not ready"));
        }
        let Some(PendingImage::Ready(frame)) = self.pending.take() else {
            return Err(DeviceError::new(
                ErrorKind::Internal,
                "ready INDI image is missing",
            ));
        };
        self.last_image =
            (frame.exposure_start != Timestamp::UNIX_EPOCH).then_some(frame.exposure_start);
        Ok(frame)
    }

    async fn abort_exposure(&mut self) -> DeviceResult<()> {
        if self.pending.take().is_none() {
            return Ok(());
        }
        self.last_abort = Some(Instant::now());
        let snapshot = self.connected_snapshot().await?;
        self.write(
            &snapshot,
            self.vectors.abort,
            [("ABORT", MemberValue::Switch(true))],
        )
        .await
    }

    async fn set_gain(&mut self, gain: i32) -> DeviceResult<()> {
        self.number(GAIN, f64::from(gain)).await
    }

    async fn set_offset(&mut self, offset: i32) -> DeviceResult<()> {
        self.number(OFFSET, f64::from(offset)).await
    }

    async fn set_usb_limit(&mut self, limit: i32) -> DeviceResult<()> {
        self.number(USB_LIMIT, f64::from(limit)).await
    }

    async fn set_readout_mode(&mut self, mode: u32) -> DeviceResult<()> {
        let snapshot = self.connected_snapshot().await?;
        let modes = self.view(&snapshot).readout_members();
        if modes.is_empty() {
            return Err(DeviceError::not_supported("INDI camera readout mode"));
        }
        let member = modes.get(mode as usize).ok_or_else(|| {
            DeviceError::invalid("readout mode is outside the INDI camera limits")
        })?;
        self.select(&snapshot, READOUT_MODE, &member.name, true)
            .await
    }

    async fn set_dew_heater(&mut self, on: bool) -> DeviceResult<()> {
        self.number(&[DEW], f64::from(u8::from(on))).await
    }

    async fn set_target_temperature(&mut self, celsius: f64) -> DeviceResult<()> {
        self.number(&[TEMPERATURE], celsius).await?;
        self.target_c = Some(celsius);
        Ok(())
    }

    async fn set_cooler(&mut self, on: bool) -> DeviceResult<()> {
        let snapshot = self.connected_snapshot().await?;
        let view = self.view(&snapshot);
        // Without a cooler switch, the set point alone starts the cooling.
        if on
            && view.state("CCD_COOLER").is_none()
            && view.writable_number(&[TEMPERATURE]).is_some()
        {
            return Ok(());
        }
        let member = if on { "COOLER_ON" } else { "COOLER_OFF" };
        self.select(&snapshot, "CCD_COOLER", member, true).await?;
        if !on {
            self.target_c = None;
        }
        Ok(())
    }

    async fn set_binning(&mut self, bin: u8) -> DeviceResult<()> {
        let snapshot = self.connected_snapshot().await?;
        let view = self.view(&snapshot);
        if bin == 0 || bin > view.max_bin() {
            return Err(DeviceError::invalid(
                "binning is outside the INDI camera limits",
            ));
        }
        if view.bins() == (bin, bin) {
            return Ok(());
        }
        self.write(
            &snapshot,
            self.vectors.binning,
            [
                ("HOR_BIN", MemberValue::Number(f64::from(bin))),
                ("VER_BIN", MemberValue::Number(f64::from(bin))),
            ],
        )
        .await
    }

    async fn pulse_guide(
        &mut self,
        direction: GuideDirection,
        duration: Duration,
    ) -> DeviceResult<()> {
        let (vector, target, opposite) = match direction {
            GuideDirection::North => (GUIDE_NS, "TIMED_GUIDE_N", "TIMED_GUIDE_S"),
            GuideDirection::South => (GUIDE_NS, "TIMED_GUIDE_S", "TIMED_GUIDE_N"),
            GuideDirection::West => (GUIDE_WE, "TIMED_GUIDE_W", "TIMED_GUIDE_E"),
            GuideDirection::East => (GUIDE_WE, "TIMED_GUIDE_E", "TIMED_GUIDE_W"),
        };
        let snapshot = self.connected_snapshot().await?;
        let maximum = self
            .view(&snapshot)
            .member((vector, target))
            .ok_or_else(|| DeviceError::not_supported("INDI camera ST4 guiding"))?
            .number
            .as_ref()
            .and_then(|number| number.max);
        let millis = duration.as_secs_f64() * 1000.0;
        if millis < 1.0 || maximum.is_some_and(|maximum| millis > maximum) {
            return Err(DeviceError::invalid(
                "INDI guide pulse duration is outside the driver limits",
            ));
        }
        let started = Instant::now();
        self.write(
            &snapshot,
            vector,
            [
                (target, MemberValue::Number(millis)),
                (opposite, MemberValue::Number(0.0)),
            ],
        )
        .await?;
        timeout(duration.saturating_add(WRITE_TIMEOUT), async {
            loop {
                let snapshot = self.connected_snapshot().await?;
                match self.view(&snapshot).state(vector) {
                    Some(PropertyState::Alert) => {
                        return Err(DeviceError::new(
                            ErrorKind::Driver,
                            "INDI camera rejected the ST4 guide pulse",
                        ));
                    }
                    Some(PropertyState::Idle | PropertyState::Ok)
                        if started.elapsed() >= duration =>
                    {
                        return Ok(());
                    }
                    None => return Err(disconnected()),
                    _ => sleep(POLL).await,
                }
            }
        })
        .await
        .map_err(|_| timed_out("INDI ST4 guide pulse did not complete"))?
    }

    async fn properties(&mut self) -> DeviceResult<Vec<DeviceProperty>> {
        let snapshot = self.connected_snapshot().await?;
        Ok(properties(&snapshot.properties, &self.device))
    }

    async fn set_properties(
        &mut self,
        changes: serde_json::Map<String, serde_json::Value>,
    ) -> DeviceResult<()> {
        let snapshot = self.connected_snapshot().await?;
        let writes = plan_writes(&snapshot.properties, &self.device, &changes)
            .map_err(|error| DeviceError::invalid(error.to_string()).with_source(error))?;
        for write in writes {
            self.control
                .write_property(snapshot.generation, write.key, write.values, WRITE_TIMEOUT)
                .await
                .map_err(control_error)?;
        }
        Ok(())
    }
}

async fn receive_image<S: AsyncRead + AsyncWrite + Unpin>(
    mut connection: BlobConnection<S>,
    mut receiver: ExposureImage,
    pool: FramePool,
    duration: Duration,
) -> DeviceResult<RawFrame> {
    timeout(duration.saturating_add(IMAGE_GRACE), async {
        let mut sequence = 0;
        loop {
            let update = connection
                .next_update()
                .await
                .map_err(|error| {
                    DeviceError::new(ErrorKind::Io, "INDI camera BLOB connection failed")
                        .with_source(error)
                })?
                .ok_or_else(disconnected)?;
            sequence += 1;
            match receiver.accept(sequence, update, &pool).await {
                Ok(Some(frame)) => return Ok(frame),
                Ok(None) => {}
                Err(error) => {
                    return Err(DeviceError::new(
                        ErrorKind::Driver,
                        "INDI camera image could not be decoded",
                    )
                    .with_source(error));
                }
            }
        }
    })
    .await
    .map_err(|_| timed_out("INDI camera did not send an image"))?
}

fn disconnected() -> DeviceError {
    DeviceError::new(ErrorKind::Disconnected, "INDI camera connection was lost")
}

fn timed_out(message: &str) -> DeviceError {
    DeviceError::new(ErrorKind::Timeout, message)
}

fn control_error(error: ClientError) -> DeviceError {
    let kind = match &error {
        ClientError::Stopped
        | ClientError::Operation(
            OperationError::Disconnected
            | OperationError::StaleGeneration
            | OperationError::Write(WriteError::Disconnected),
        ) => ErrorKind::Disconnected,
        ClientError::Operation(OperationError::Write(WriteError::Unavailable)) => {
            ErrorKind::NotSupported
        }
        ClientError::Operation(OperationError::Write(WriteError::Timeout)) => ErrorKind::Timeout,
        ClientError::Operation(OperationError::Write(WriteError::Invalid(_))) => {
            ErrorKind::InvalidArgument
        }
        ClientError::Operation(OperationError::Write(
            WriteError::Io(_) | WriteError::Receive(_),
        )) => ErrorKind::Io,
        ClientError::Operation(
            OperationError::Write(WriteError::Rejected) | OperationError::Configure(_),
        ) => ErrorKind::Driver,
    };
    DeviceError::new(kind, error.to_string()).with_source(error)
}

fn blob_connect_error(error: BlobConnectError) -> DeviceError {
    let kind = match &error {
        BlobConnectError::Timeout => ErrorKind::Timeout,
        BlobConnectError::Handshake(_) => ErrorKind::InvalidArgument,
        BlobConnectError::Io(_) => ErrorKind::Io,
    };
    DeviceError::new(kind, error.to_string()).with_source(error)
}

#[derive(Clone, Copy)]
struct View<'a> {
    store: &'a PropertyStore,
    device: &'a str,
    vectors: SensorVectors,
}

impl<'a> View<'a> {
    fn member(self, (vector, name): (&str, &str)) -> Option<&'a MemberDefinition> {
        self.store
            .get(self.device, vector)?
            .members
            .iter()
            .find(|member| member.name == name)
    }

    fn number(self, pair: (&str, &str)) -> Option<f64> {
        match &self.member(pair)?.value {
            MemberValue::Number(value) if value.is_finite() => Some(*value),
            _ => None,
        }
    }

    fn text(self, pair: Pair) -> Option<&'a str> {
        match &self.member(pair)?.value {
            MemberValue::Text(value) => Some(value),
            _ => None,
        }
    }

    fn switch(self, pair: (&str, &str)) -> bool {
        self.member(pair)
            .is_some_and(|member| member.value == MemberValue::Switch(true))
    }

    fn state(self, vector: &str) -> Option<PropertyState> {
        self.store
            .get(self.device, vector)
            .map(|vector| vector.state)
    }

    fn timestamp(self, vector: &str) -> Option<Timestamp> {
        let timestamp = self.store.get(self.device, vector)?.timestamp.as_deref()?;
        timestamp.parse().ok().or_else(|| {
            timestamp
                .parse::<DateTime>()
                .ok()?
                .to_zoned_datetime(TimeZone::UTC)
                .ok()
                .map(|time| time.timestamp())
        })
    }

    fn writable(self, vector: &str) -> bool {
        self.store
            .get(self.device, vector)
            .is_some_and(|vector| vector.permission != Some(Permission::ReadOnly))
    }

    fn readable(self, vector: &str) -> bool {
        self.store
            .get(self.device, vector)
            .is_some_and(|vector| vector.permission != Some(Permission::WriteOnly))
    }

    fn readout_members(self) -> &'a [MemberDefinition] {
        self.store
            .get(self.device, READOUT_MODE)
            .filter(|vector| vector.kind == crate::property::VectorKind::Switch)
            .map_or(&[], |vector| vector.members.as_slice())
    }

    fn existing_number(self, candidates: &[Pair]) -> Option<Pair> {
        candidates
            .iter()
            .copied()
            .find(|pair| self.number(*pair).is_some())
    }

    fn writable_number(self, candidates: &[Pair]) -> Option<Pair> {
        candidates
            .iter()
            .copied()
            .find(|pair| self.writable(pair.0) && self.number(*pair).is_some())
    }

    fn range(self, candidates: &[Pair]) -> RangeCaps {
        let Some(pair) = self.writable_number(candidates) else {
            return RangeCaps::default();
        };
        let Some(member) = self.member(pair) else {
            return RangeCaps::default();
        };
        let current = self.number(pair).unwrap_or_default();
        let limits = member.number.as_ref();
        // A missing limit means that the driver accepts any value on that side.
        let min = limits.and_then(|number| number.min);
        let max = limits.and_then(|number| number.max);
        RangeCaps {
            can_set: true,
            min: min.unwrap_or(current.min(0.0)).ceil() as i32,
            max: max.map_or(i32::MAX, |max| max.floor() as i32),
            default: current as i32,
            presets: Vec::new(),
        }
    }

    fn dimensions(self) -> Option<(u32, u32)> {
        let width = as_dimension(self.number((self.vectors.info, self.vectors.width))?)?;
        let height = as_dimension(self.number((self.vectors.info, self.vectors.height))?)?;
        (width > 0 && height > 0).then_some((width, height))
    }

    fn bins(self) -> (u8, u8) {
        let bin = |name| {
            byte_bound(
                self.number((self.vectors.binning, name)).unwrap_or(1.0),
                u8::MAX,
            )
        };
        (bin("HOR_BIN"), bin("VER_BIN"))
    }

    fn max_bin(self) -> u8 {
        if !self.writable(self.vectors.binning) {
            return 1;
        }
        let max = |name| {
            let maximum = self
                .member((self.vectors.binning, name))
                .and_then(|member| member.number.as_ref())
                .and_then(|number| number.max)
                .unwrap_or(1.0);
            byte_bound(maximum, u8::MAX)
        };
        max("HOR_BIN").min(max("VER_BIN"))
    }

    fn capabilities(self) -> DeviceResult<CameraCaps> {
        let (width, height) = self
            .dimensions()
            .ok_or_else(|| DeviceError::not_supported("INDI camera sensor dimensions"))?;
        let max_bin = self.max_bin();
        let exposure = self
            .member(self.vectors.exposure)
            .and_then(|member| member.number.as_ref());
        let pixel_size_um = self
            .number((self.vectors.info, self.vectors.pixel_size))
            .or_else(|| self.number((self.vectors.info, "CCD_PIXEL_SIZE_X")))
            .or_else(|| self.number((self.vectors.info, "GUIDER_PIXEL_SIZE_X")))
            .unwrap_or_default();
        let primary = self.vectors.info == PRIMARY.info;
        let sensor_type = if primary {
            match self.text(("CCD_CFA", "CFA_TYPE")) {
                Some("RGGB") => SensorType::Rggb,
                Some("BGGR") => SensorType::Bggr,
                Some("GRBG") => SensorType::Grbg,
                Some("GBRG") => SensorType::Gbrg,
                _ => SensorType::Monochrome,
            }
        } else {
            SensorType::Monochrome
        };
        let offset = |name| {
            primary
                .then(|| {
                    self.text(("CCD_CFA", name))
                        .and_then(|value| value.parse().ok())
                })
                .flatten()
                .unwrap_or_default()
        };
        Ok(CameraCaps {
            width,
            height,
            pixel_size_um,
            bit_depth: byte_bound(
                self.number((self.vectors.info, self.vectors.bit_depth))
                    .unwrap_or(16.0),
                16,
            ),
            sensor_type,
            bayer_offset: (offset("CFA_OFFSET_X"), offset("CFA_OFFSET_Y")),
            max_bin,
            binning_modes: (1..=max_bin).collect(),
            can_set_temperature: self.writable_number(&[TEMPERATURE]).is_some(),
            has_dew_heater: self.writable_number(&[DEW]).is_some(),
            gain: self.range(GAIN),
            offset: self.range(OFFSET),
            usb_limit: self.range(USB_LIMIT),
            readout_modes: self
                .readout_members()
                .iter()
                .map(|member| {
                    member
                        .label
                        .as_deref()
                        .filter(|label| !label.is_empty())
                        .unwrap_or(&member.name)
                        .to_owned()
                })
                .collect(),
            exposure_min_s: exposure
                .and_then(|range| range.min)
                .filter(|min| *min >= 0.0)
                .unwrap_or_default(),
            exposure_max_s: exposure
                .and_then(|range| range.max)
                .filter(|max| *max > 0.0)
                .unwrap_or(3600.0),
            can_subframe: self.writable(self.vectors.frame),
            can_pulse_guide: self.writable(GUIDE_NS) && self.writable(GUIDE_WE),
            sensor_name: self
                .text(("CCD_SENSOR", "CCD_SENSOR_NAME"))
                .unwrap_or_default()
                .to_owned(),
            ..CameraCaps::default()
        })
    }

    fn status(self, target_temperature_c: Option<f64>) -> CameraStatus {
        let temperature_c = self.number(TEMPERATURE);
        let cooler_power_pct = self
            .number(("CCD_COOLER_POWER", "COOLER_POWER"))
            .or_else(|| self.number(("CCD_COOLER_POWER", "CCD_COOLER_VALUE")));
        let integer = |candidates| {
            self.existing_number(candidates)
                .and_then(|pair| self.number(pair))
                .map(|value| value as i32)
        };
        CameraStatus {
            temperature_c,
            cooler_on: if self.readable("CCD_COOLER") {
                self.switch(("CCD_COOLER", "COOLER_ON"))
            } else {
                cooler_power_pct.is_some_and(|power| power > 0.0) || target_temperature_c.is_some()
            },
            cooler_power_pct,
            target_temperature_c,
            at_target_temperature: temperature_c
                .zip(target_temperature_c)
                .is_some_and(|(actual, target)| (actual - target).abs() <= 0.5),
            gain: integer(GAIN),
            offset: integer(OFFSET),
            usb_limit: integer(USB_LIMIT),
            binning: self.bins().0,
            readout_mode: self
                .readout_members()
                .iter()
                .position(|member| member.value == MemberValue::Switch(true))
                .and_then(|index| u32::try_from(index).ok()),
            dew_heater_on: self.number(DEW).is_some_and(|value| value > 0.0),
            ..CameraStatus::default()
        }
    }

    fn frame_values(self, requested: Option<SubFrame>) -> DeviceResult<Option<FrameValues>> {
        if !self.writable(self.vectors.frame) {
            return if requested.is_none() {
                Ok(None)
            } else {
                Err(DeviceError::not_supported("INDI camera subframe"))
            };
        }
        let (width, height) = self
            .dimensions()
            .ok_or_else(|| DeviceError::not_supported("INDI camera sensor dimensions"))?;
        let region = if let Some(region) = requested {
            let (horizontal, vertical) = self.bins();
            [
                region.x.checked_mul(u32::from(horizontal)),
                region.y.checked_mul(u32::from(vertical)),
                region.width.checked_mul(u32::from(horizontal)),
                region.height.checked_mul(u32::from(vertical)),
            ]
        } else {
            [Some(0), Some(0), Some(width), Some(height)]
        };
        let [Some(x), Some(y), Some(w), Some(h)] = region else {
            return Err(DeviceError::invalid(
                "INDI camera subframe is outside the sensor",
            ));
        };
        if w == 0
            || h == 0
            || x.checked_add(w).is_none_or(|right| right > width)
            || y.checked_add(h).is_none_or(|bottom| bottom > height)
        {
            return Err(DeviceError::invalid(
                "INDI camera subframe is outside the sensor",
            ));
        }
        let names = ["X", "Y", "WIDTH", "HEIGHT"];
        let current = names.map(|name| {
            self.number((self.vectors.frame, name))
                .and_then(as_dimension)
        });
        if current == region {
            return Ok(None);
        }
        let [x, y, w, h] = [x, y, w, h].map(|value| MemberValue::Number(f64::from(value)));
        Ok(Some([("X", x), ("Y", y), ("WIDTH", w), ("HEIGHT", h)]))
    }
}

#[allow(
    clippy::cast_sign_loss,
    reason = "The dimension is range-checked before conversion."
)]
fn as_dimension(value: f64) -> Option<u32> {
    (0.0..=f64::from(u32::MAX))
        .contains(&value)
        .then_some(value as u32)
}

#[allow(
    clippy::cast_sign_loss,
    reason = "The value is clamped to a positive byte range."
)]
fn byte_bound(value: f64, max: u8) -> u8 {
    if value.is_finite() {
        value.clamp(1.0, f64::from(max)) as u8
    } else {
        1
    }
}

#[cfg(test)]
mod tests {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    use ferrosky_imageio::fits::{BLOCK, CARD_LEN};
    use tokio::io::{AsyncWriteExt, duplex};

    use super::*;
    use crate::mock::{MockDriver, echo};
    use crate::protocol::{ServerMessage, decode};

    const SENSOR: &str = r#"<defNumberVector device="Rig" name="CCD_INFO" state="Ok" perm="ro"><defNumber name="CCD_MAX_X">4000</defNumber><defNumber name="CCD_MAX_Y">3000</defNumber></defNumberVector>
        <defNumberVector device="Rig" name="CCD_EXPOSURE" state="Ok" perm="rw"><defNumber name="CCD_EXPOSURE_VALUE" min="0.01" max="20">0</defNumber></defNumberVector>"#;
    const SET_POINT: &str = r#"<defNumberVector device="Rig" name="CCD_TEMPERATURE" state="Ok" perm="rw"><defNumber name="CCD_TEMPERATURE_VALUE" min="-50" max="50">20</defNumber></defNumberVector>"#;

    fn camera(driver: &MockDriver) -> IndiCamera {
        IndiCamera::new(
            driver.client.clone(),
            "127.0.0.1:0".parse().unwrap(),
            "Rig".into(),
            CameraChannel::Primary,
            FramePool::new(1),
        )
    }

    fn request(light: bool, duration: Duration) -> ExposureRequest {
        ExposureRequest {
            duration,
            light,
            subframe: None,
        }
    }

    #[tokio::test]
    async fn compression_left_on_is_switched_off_before_an_exposure() {
        let driver = MockDriver::start(
            &format!(
                r#"{SENSOR}<defSwitchVector device="Rig" name="CCD_COMPRESSION" state="Ok" perm="rw" rule="OneOfMany"><defSwitch name="INDI_ENABLED">On</defSwitch><defSwitch name="INDI_DISABLED">Off</defSwitch></defSwitchVector>"#
            ),
            |frame| echo(frame, "Ok"),
        )
        .await;
        let mut camera = camera(&driver);
        camera.connect().await.unwrap();
        for _ in 0..2 {
            let snapshot = camera.connected_snapshot().await.unwrap();
            camera
                .prepare_frame(&snapshot, &request(true, Duration::from_secs(1)))
                .await
                .unwrap();
        }
        assert_eq!(driver.writes(), ["CCD_COMPRESSION.INDI_DISABLED"]);
    }

    #[tokio::test]
    async fn a_camera_without_a_cooler_switch_cools_by_its_set_point() {
        let driver =
            MockDriver::start(&format!("{SENSOR}{SET_POINT}"), |frame| echo(frame, "Busy")).await;
        let mut camera = camera(&driver);
        camera.connect().await.unwrap();
        assert!(camera.capabilities().await.unwrap().can_set_temperature);
        camera.set_cooler(true).await.unwrap();
        camera.set_target_temperature(-10.0).await.unwrap();
        assert!(camera.status().await.unwrap().cooler_on);
        // There is no way to switch it off, which must not look like success.
        let error = camera.set_cooler(false).await.unwrap_err();
        assert_eq!(error.kind, ErrorKind::NotSupported);
        assert_eq!(
            driver.writes(),
            ["CCD_TEMPERATURE.CCD_TEMPERATURE_VALUE=-10"]
        );
    }

    #[tokio::test]
    async fn a_camera_that_defines_its_controls_late_keeps_them() {
        let driver = MockDriver::start(SENSOR, |frame| echo(frame, "Ok")).await;
        let mut camera = camera(&driver);
        let late = async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            driver.send(SET_POINT).await;
        };
        let (connected, ()) = tokio::join!(camera.connect(), late);
        connected.unwrap();
        assert!(camera.capabilities().await.unwrap().can_set_temperature);
    }

    #[test]
    fn gain_without_limits_can_be_set() {
        let store = store(&[
            r#"<defNumberVector device="Camera" name="CCD_GAIN" perm="rw"><defNumber name="GAIN" min="0" max="0" step="0">90</defNumber></defNumberVector>"#,
        ]);
        let view = View {
            store: &store,
            device: "Camera",
            vectors: PRIMARY,
        };
        let gain = view.range(GAIN);
        assert!(gain.can_set);
        assert_eq!((gain.min, gain.max, gain.default), (0, i32::MAX, 90));
    }

    #[test]
    fn darks_below_the_minimum_use_the_shortest_exposure() {
        let caps = CameraCaps {
            exposure_min_s: 0.5,
            ..CameraCaps::default()
        };
        let short = Duration::ZERO;
        let long = Duration::from_secs(3);
        assert_eq!(
            request(false, short).at_least(caps.exposure_min_s).duration,
            Duration::from_millis(500)
        );
        assert_eq!(
            request(false, long).at_least(caps.exposure_min_s).duration,
            long
        );
        assert_eq!(
            request(true, short).at_least(caps.exposure_min_s).duration,
            short
        );
    }

    fn store(definitions: &[&str]) -> PropertyStore {
        let mut store = PropertyStore::new();
        for xml in definitions {
            let ServerMessage::Define(vector) = decode(xml.as_bytes(), 0).unwrap() else {
                panic!("expected a property definition");
            };
            store.define(vector);
        }
        store
    }

    #[test]
    fn secondary_sensor_has_its_own_dimensions_limits_and_frame_coordinates() {
        let store = store(&[
            r#"<defNumberVector device="Camera" name="CCD_INFO" perm="ro"><defNumber name="CCD_MAX_X">4000</defNumber><defNumber name="CCD_MAX_Y">3000</defNumber></defNumberVector>"#,
            r#"<defNumberVector device="Camera" name="GUIDER_INFO" perm="ro"><defNumber name="GUIDER_MAX_X">1024</defNumber><defNumber name="GUIDER_MAX_Y">768</defNumber></defNumberVector>"#,
            r#"<defNumberVector device="Camera" name="GUIDER_EXPOSURE" perm="rw"><defNumber name="GUIDER_EXPOSURE_VALUE" min="0.01" max="20">0</defNumber></defNumberVector>"#,
            r#"<defNumberVector device="Camera" name="GUIDER_BINNING" perm="rw"><defNumber name="HOR_BIN" max="4">2</defNumber><defNumber name="VER_BIN" max="3">3</defNumber></defNumberVector>"#,
            r#"<defNumberVector device="Camera" name="GUIDER_FRAME" perm="rw"><defNumber name="X">20</defNumber><defNumber name="Y">60</defNumber><defNumber name="WIDTH">200</defNumber><defNumber name="HEIGHT">120</defNumber></defNumberVector>"#,
        ]);
        let guide = View {
            store: &store,
            device: "Camera",
            vectors: GUIDE,
        };
        let primary = View {
            vectors: PRIMARY,
            ..guide
        };
        let caps = guide.capabilities().unwrap();
        assert_eq!((caps.width, caps.height, caps.max_bin), (1024, 768, 3));
        assert_eq!((caps.exposure_min_s, caps.exposure_max_s), (0.01, 20.0));
        assert_eq!(primary.dimensions(), Some((4000, 3000)));
        let region = SubFrame {
            x: 10,
            y: 20,
            width: 100,
            height: 40,
        };
        assert!(guide.frame_values(Some(region)).unwrap().is_none());
        assert_eq!(
            guide
                .frame_values(None)
                .unwrap()
                .unwrap()
                .map(|(_, value)| value),
            [0.0, 0.0, 1024.0, 768.0].map(MemberValue::Number)
        );
        let overflow = SubFrame {
            x: u32::MAX,
            ..region
        };
        assert_eq!(
            guide.frame_values(Some(overflow)).unwrap_err().kind,
            ErrorKind::InvalidArgument
        );
    }

    #[tokio::test]
    async fn background_read_skips_empty_primary_and_retired_exposure_images() {
        let mut fits = vec![b' '; BLOCK];
        for (card, line) in fits.as_chunks_mut::<CARD_LEN>().0.iter_mut().zip([
            "SIMPLE  = T",
            "BITPIX  = 16",
            "NAXIS   = 2",
            "NAXIS1  = 1",
            "NAXIS2  = 1",
            "BZERO   = 32768",
            "END",
        ]) {
            card[..line.len()].copy_from_slice(line.as_bytes());
        }
        fits.extend_from_slice(&[0x80, 0x0c]);
        let retired = STANDARD.encode(&fits);
        fits[BLOCK + 1] = 42;
        let encoded = STANDARD.encode(fits);
        let (camera, mut driver) = duplex(16 * 1024);
        let reader = BlobConnection::start(camera, "Camera".into(), 8192, 8192)
            .await
            .unwrap();
        driver.write_all(format!(
            r#"<setBLOBVector device="Camera" name="CCD1" timestamp="2026-11-20T00:00:02"><oneBLOB name="CCD1" format=".fits">{retired}</oneBLOB></setBLOBVector>
            <setBLOBVector device="Camera" name="CCD2"><oneBLOB name="CCD2"/></setBLOBVector>
            <setBLOBVector device="Camera" name="CCD2" timestamp="2026-11-20T00:00:01"><oneBLOB name="CCD2" format=".fits">{retired}</oneBLOB></setBLOBVector>
            <setBLOBVector device="Camera" name="CCD2" timestamp="2026-11-20T00:00:02"><oneBLOB name="CCD2" format=".fits">{encoded}</oneBLOB></setBLOBVector>"#
        ).as_bytes()).await.unwrap();
        let pool = FramePool::new(1);
        let fence = "2026-11-20T00:00:01.000000001Z".parse().unwrap();
        let receiver =
            ExposureImage::new("Camera".into(), CameraChannel::Guide, None, 0, Some(fence));
        let image = receive_image(reader, receiver, pool.clone(), Duration::ZERO)
            .await
            .unwrap();
        assert_eq!(&*image.pixels, &[42]);
        assert_eq!(pool.allocations(), 1);
    }
}
