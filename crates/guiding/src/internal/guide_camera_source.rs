// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyGuider/Internal/GuideCameraSource.cs

//! Guide-camera source over the `guide-camera` slot. Port of `reference/pins/NINA.Equipment/Equipment/MyGuider/Internal/GuideCameraSource.cs`.
//!
//! The slot chooses, connects and configures the camera; this takes the guide frames through its
//! [`CameraHandle`]. While the guider runs it holds the slot's capture block
//! ([`GuideCameraSource::acquire`]), so no other guider capture runs between two guide frames.
//! The block can carry an application-level lease (a job resource claim, see
//! [`GuideCameraSource::acquire_with`]) that is released together with it. The source never
//! disconnects the camera.

use std::any::Any;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::Duration;

use ferrosky_core::CancellationToken;
use ferrosky_core::error::ErrorKind;
use ferrosky_equipment::{CameraConfig, CameraHandle, ExposureRequest};
use ferrosky_guide_engine::core::{
    CameraSource, CaptureRequest, GainRange, GuideCameraError, GuideFrame, IntRect, Time,
};
use futures::future::BoxFuture;

/// Added to the exposure before a frame times out: download (USB 2 guide cameras, busy Pi) and
/// image decoding.
pub const TIMEOUT_MARGIN: Duration = Duration::from_secs(30);

/// Device ids whose capture block is held by a [`GuideCameraSource`] of this process.
static HELD: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

fn held() -> MutexGuard<'static, HashSet<String>> {
    HELD.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// What the capture block keeps alive: the registry entry and an optional caller lease.
struct Block {
    id: String,
    _lease: Option<Box<dyn Any + Send + Sync>>,
}

impl Drop for Block {
    fn drop(&mut self) {
        held().remove(&self.id);
    }
}

/// The guide camera as the engine's frame source.
pub struct GuideCameraSource {
    camera: CameraHandle,
    block: Mutex<Option<Block>>,
    holds_block: AtomicBool,
}

impl GuideCameraSource {
    /// A source over the guide camera slot's handle. Call [`Self::acquire`] before the first
    /// capture.
    #[must_use]
    pub fn new(camera: CameraHandle) -> Self {
        Self {
            camera,
            block: Mutex::new(None),
            holds_block: AtomicBool::new(false),
        }
    }

    /// The camera handle.
    #[must_use]
    pub fn camera(&self) -> &CameraHandle {
        &self.camera
    }

    /// The camera's name as calibrations and dark libraries are stored under it: the device id
    /// for INDI cameras, `Name [Id]` for others (identical models differ by their id). `None`
    /// while the guide camera is not connected.
    #[must_use]
    pub fn name_of(camera: &CameraHandle) -> Option<String> {
        if !camera.is_connected() {
            return None;
        }
        let d = camera.descriptor();
        if d.id.is_empty() {
            return None;
        }
        Some(if d.backend == "indi" {
            d.id.clone()
        } else {
            format!("{} [{}]", d.name, d.id)
        })
    }

    /// Takes the slot's capture block for the guider.
    ///
    /// # Errors
    /// Another guide camera source of this process holds the block.
    pub fn acquire(&self) -> Result<(), GuideCameraError> {
        self.acquire_inner(None)
    }

    /// Like [`Self::acquire`], and keeps `lease` (e.g. the job manager's resource claim) alive
    /// until [`Self::release`] or until the source is dropped.
    ///
    /// # Errors
    /// Another guide camera source of this process holds the block.
    pub fn acquire_with(&self, lease: impl Any + Send + Sync) -> Result<(), GuideCameraError> {
        self.acquire_inner(Some(Box::new(lease)))
    }

    fn acquire_inner(
        &self,
        lease: Option<Box<dyn Any + Send + Sync>>,
    ) -> Result<(), GuideCameraError> {
        let mut block = self
            .block
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if block.is_some() {
            return Ok(());
        }
        let id = self.camera.descriptor().id.clone();
        if !held().insert(id.clone()) {
            return Err(GuideCameraError::Failed(
                "The guide camera is busy with another exposure; try again when it has finished."
                    .to_owned(),
            ));
        }
        *block = Some(Block { id, _lease: lease });
        self.holds_block.store(true, Ordering::Release);
        Ok(())
    }

    /// Releases the capture block (and the lease). The camera stays connected.
    pub fn release(&self) {
        let mut block = self
            .block
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.holds_block.store(false, Ordering::Release);
        *block = None;
    }

    /// Whether the block is held.
    #[must_use]
    pub fn holds_block(&self) -> bool {
        self.holds_block.load(Ordering::Acquire)
    }

    fn bits(&self) -> i32 {
        self.camera.state().capabilities.map_or(16, |c| {
            if c.bit_depth > 0 {
                i32::from(c.bit_depth).clamp(8, 16)
            } else {
                16
            }
        })
    }

    async fn abort_own_exposure(&self) {
        // only the guider's own exposure: without the block the exposure belongs to someone else
        if self.holds_block()
            && let Err(e) = self.camera.abort().await
            && e.kind != ErrorKind::Conflict
        {
            tracing::debug!(error = %e, "InternalGuider: aborting the guide exposure failed");
        }
    }

    async fn capture_frame(
        &self,
        req: CaptureRequest,
        ct: &CancellationToken,
    ) -> Result<GuideFrame, GuideCameraError> {
        let state = self.camera.state();
        let (Some(caps), true) = (state.capabilities.as_ref(), state.connected) else {
            return Err(GuideCameraError::Failed(
                "The guide camera is not connected.".to_owned(),
            ));
        };
        if !self.holds_block() {
            return Err(GuideCameraError::Failed(
                "The guide camera is not reserved for the guider.".to_owned(),
            ));
        }
        if ct.is_cancelled() {
            return Err(GuideCameraError::Cancelled);
        }

        let binning = req.binning.max(1);
        let bin = u8::try_from(binning).unwrap_or(u8::MAX);
        // configure only what differs from the camera's current settings: gain and offset of the
        // guide camera's own settings stay untouched when the request has none
        let status = state.status.as_ref();
        let mut cfg = CameraConfig::default();
        if let Some(g) = req.gain
            && status.is_none_or(|s| s.gain != Some(g))
        {
            cfg.gain = Some(g);
        }
        if let Some(o) = req.offset
            && status.is_none_or(|s| s.offset != Some(o))
        {
            cfg.offset = Some(o);
        }
        if status.is_none_or(|s| s.binning != bin) {
            cfg.binning = Some(bin);
        }
        if cfg != CameraConfig::default() {
            self.camera.configure(cfg).await.map_err(|e| {
                GuideCameraError::Failed(format!("The guide camera could not be configured: {e}"))
            })?;
        }

        let mut seconds = (req.exposure_ms / 1000.0).max(0.001);
        seconds = seconds.max(caps.exposure_min_s);
        if caps.exposure_max_s > 0.0 {
            seconds = seconds.min(caps.exposure_max_s);
        }
        let duration = Duration::from_secs_f64(seconds);
        let timeout = duration + TIMEOUT_MARGIN;
        let started: Time = Time::now();

        // The guide frame is always the full frame, as in PINS: the engine crops itself.
        let exposure = self.camera.expose(ExposureRequest::light(duration), ct);
        let raw = match tokio::time::timeout(timeout, exposure).await {
            Ok(Ok(raw)) => raw,
            Ok(Err(e)) if ct.is_cancelled() || e.kind == ErrorKind::Cancelled => {
                self.abort_own_exposure().await;
                return Err(GuideCameraError::Cancelled);
            }
            Ok(Err(e)) => {
                self.abort_own_exposure().await;
                return Err(GuideCameraError::Failed(format!(
                    "The guide exposure failed: {e}"
                )));
            }
            Err(_) => {
                // the dropped future cancelled the exposure at the camera actor
                self.abort_own_exposure().await;
                return Err(GuideCameraError::Failed(format!(
                    "The guide exposure timed out after {:.0} s.",
                    timeout.as_secs_f64()
                )));
            }
        };

        let no_image =
            || GuideCameraError::Failed("The guide camera returned no image.".to_owned());
        let width = i32::try_from(raw.width).map_err(|_| no_image())?;
        let height = i32::try_from(raw.height).map_err(|_| no_image())?;
        // a copy: the engine works on the frame while the pooled buffer returns to the pool
        let mut frame =
            GuideFrame::from_pixels(width, height, raw.pixels.to_vec()).map_err(|e| {
                GuideCameraError::Failed(format!("The guide camera returned bad pixel data: {e}"))
            })?;
        frame.subframe = IntRect::EMPTY;
        frame.bits_per_pixel = self.bits();
        frame.exposure_ms = req.exposure_ms;
        frame.binning = binning;
        frame.start_time = started;
        Ok(frame)
    }
}

impl Drop for GuideCameraSource {
    fn drop(&mut self) {
        self.release();
    }
}

impl CameraSource for GuideCameraSource {
    fn name(&self) -> String {
        Self::name_of(&self.camera).unwrap_or_else(|| "Guide camera".to_owned())
    }

    fn is_connected(&self) -> bool {
        self.camera.is_connected()
    }

    fn sensor_width(&self) -> i32 {
        self.camera
            .state()
            .capabilities
            .map_or(0, |c| i32::try_from(c.width).unwrap_or(0))
    }

    fn sensor_height(&self) -> i32 {
        self.camera
            .state()
            .capabilities
            .map_or(0, |c| i32::try_from(c.height).unwrap_or(0))
    }

    fn pixel_size_um(&self) -> f64 {
        self.camera.state().capabilities.map_or(0.0, |c| {
            if c.pixel_size_um.is_finite() && c.pixel_size_um > 0.0 {
                c.pixel_size_um
            } else {
                0.0
            }
        })
    }

    fn max_binning(&self) -> i32 {
        self.camera.state().capabilities.map_or(1, |c| {
            c.binning_modes
                .iter()
                .copied()
                .max()
                .map_or(1, |m| i32::from(m).max(1))
        })
    }

    fn max_adu(&self) -> u16 {
        0
    }

    fn bits_per_pixel(&self) -> i32 {
        self.bits()
    }

    fn gain_range(&self) -> Option<GainRange> {
        let state = self.camera.state();
        let caps = state.capabilities?;
        let settable = caps.gain.can_set && caps.gain.max > caps.gain.min;
        Some(GainRange {
            gain_min: settable.then_some(caps.gain.min),
            gain_max: settable.then_some(caps.gain.max),
            current_gain: state.status.and_then(|s| s.gain),
        })
    }

    fn capture<'a>(
        &'a self,
        req: CaptureRequest,
        ct: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<GuideFrame, GuideCameraError>> {
        Box::pin(self.capture_frame(req, ct))
    }

    fn abort(&self) -> BoxFuture<'_, ()> {
        Box::pin(self.abort_own_exposure())
    }

    /// The engine reconnects after failed frames. The guide camera belongs to its slot: the
    /// guider never reconnects it, it carries on while the slot is connected and fails otherwise.
    fn reconnect<'a>(
        &'a self,
        _ct: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), GuideCameraError>> {
        Box::pin(async move {
            if self.camera.is_connected() {
                Ok(())
            } else {
                Err(GuideCameraError::Failed(
                    "The guide camera is disconnected; connect it again to continue guiding."
                        .to_owned(),
                ))
            }
        })
    }
}
