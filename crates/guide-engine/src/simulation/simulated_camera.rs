// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Simulation/SimulatedCamera.cs

//! Simulated guide camera: renders the [`SimulatedSky`] as seen through the
//! [`SimulatedMount`] onto a 16-bit sensor with a physical noise model.
//!
//! Sky→sensor mapping (unbinned pixels, y down): a sky vector (East e, North n) in arcsec maps to
//! `(e·E + n·N) / scale` with `E = (cos θ, sin θ)` and `N = (−sin θ, cos θ)`
//! (`N = (sin θ, −cos θ)` when `mirrored`), θ = `camera_angle_deg`, plus 180° on pier side West. A star sits at
//! `centre + map(starOffset − pointingError + seeing)`, so a West pulse (pointing moves West)
//! moves stars along +E on the sensor. The sensor centre is ((W−1)/2, (H−1)/2); pixel centres are
//! integer coordinates; binned coordinates are `(x − (b−1)/2) / b`.
//!
//! Image model per binned pixel in electrons: sky + dark current (×b²) + stars (Moffat PSF, flux
//! normalised to the rendered window, motion over the exposure integrated with up to
//! `max_motion_sub_samples` PSF copies), then Poisson shot noise and Gaussian
//! read noise, converted to ADU with the conversion gain of the requested gain setting, bias added,
//! fixed hot/cold pixels applied and clamped to the saturation level. Noise is seeded per
//! (seed, frame, row), so frames are reproducible.

#![allow(
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "faithful port: literal C# integer conversions"
)]

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use futures::future::BoxFuture;
use tokio_util::sync::CancellationToken;

use super::config::{CameraSimConfig, SkyOffset};
use super::sim_random::{PoissonTable, SimRng, gaussian_table, hash};
use super::simulated_mount::SimulatedMount;
use super::simulated_sky::SimulatedSky;
use crate::core::{
    CameraSource, CaptureRequest, Clock, GainRange, GuideCameraError, GuideFrame, GuideOptics,
    GuidePoint, IntRect, PierSide,
};

/// Ground truth for one star (frame pixel coordinates at the frame's binning).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StarTruth {
    /// Index into [`SimulatedSky::stars`].
    pub index: i32,
    /// Expected centroid X: mean position over the exposure including seeing (noise free).
    pub x: f64,
    /// Expected centroid Y.
    pub y: f64,
    /// Mean position over the exposure from the mount pointing only (X).
    pub no_seeing_x: f64,
    /// Mean position over the exposure from the mount pointing only (Y).
    pub no_seeing_y: f64,
    /// Total electrons deposited by the star in the frame (0 when occluded).
    pub flux_electrons: f64,
    /// Instrumental magnitude.
    pub magnitude: f64,
    /// True when the position lies inside the frame (and subframe, if any).
    pub in_frame: bool,
}

/// Ground truth of one rendered frame.
#[derive(Debug, Clone, PartialEq)]
pub struct FrameTruth {
    /// Frame counter.
    pub frame_number: i64,
    /// Start of the exposure, seconds.
    pub start_sec: f64,
    /// Exposure, ms.
    pub exposure_ms: f64,
    /// Binning.
    pub binning: i32,
    /// Physical pier side during the frame.
    pub pier_side: PierSide,
    /// Mount pointing error averaged over the exposure (arcsec on the sky, no seeing).
    pub mean_pointing_error: SkyOffset,
    /// Mean transparency over the exposure.
    pub transparency: f64,
    /// Truth of every star.
    pub stars: Vec<StarTruth>,
}

/// Kinds of injectable capture faults.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureFault {
    /// The exposure completes but the download fails (error after the exposure time).
    Failure,
    /// No image arrives; error after exposure + `timeout_ms`.
    Timeout,
    /// The camera drops off; captures fail until [`CameraSource::reconnect`].
    Disconnect,
}

#[derive(Debug, Clone, Copy)]
struct CameraAxes {
    angle_deg: f64,
    cos: f64,
    sin: f64,
}

impl CameraAxes {
    fn new(angle_deg: f64) -> Self {
        Self {
            angle_deg,
            cos: (angle_deg * std::f64::consts::PI / 180.0).cos(),
            sin: (angle_deg * std::f64::consts::PI / 180.0).sin(),
        }
    }
}

#[derive(Default)]
struct RenderBuffers {
    star_buffer: Vec<f32>,
    psf_weights: Vec<f64>,
}

/// A hot pixel: unbinned sensor coordinates and ADU value.
pub type HotPixel = (i32, i32, u16);

/// Simulated guide camera (see the module documentation).
pub struct SimulatedCamera {
    /// The configuration.
    pub config: CameraSimConfig,
    /// The sky.
    pub sky: Arc<SimulatedSky>,
    /// The mount.
    pub mount: Arc<SimulatedMount>,
    clock: Arc<dyn Clock>,
    is_connected: AtomicBool,
    max_adu: u16,
    hot_pixels: Vec<HotPixel>,
    cold_pixels: Vec<(i32, i32)>,
    axes: Mutex<CameraAxes>,
    injected_faults: Mutex<VecDeque<CaptureFault>>,
    render: Mutex<RenderBuffers>,
    frame_counter: AtomicI64,
    current_capture: Mutex<Option<(u64, CancellationToken)>>,
    capture_ids: AtomicI64,
    last_truth: Mutex<Option<Arc<FrameTruth>>>,
    current_gain: AtomicI32,
}

impl std::fmt::Debug for SimulatedCamera {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SimulatedCamera")
            .field("name", &self.config.name)
            .finish_non_exhaustive()
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl SimulatedCamera {
    /// Creates the camera.
    #[must_use]
    pub fn new(
        config: CameraSimConfig,
        sky: Arc<SimulatedSky>,
        mount: Arc<SimulatedMount>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        let axes = CameraAxes::new(config.camera_angle_deg);
        let max_adu = u16::try_from(
            i32::from(config.max_adu).min((1 << config.bits_per_pixel.clamp(8, 16)) - 1),
        )
        .unwrap_or(u16::MAX);
        let current_gain = clamp_gain(&config, config.default_gain);

        let mut rng =
            SimRng::from_keys(&[i64::from(config.defect_seed).cast_unsigned(), 0x00DE_FEC7]);
        let n_hot = usize::try_from(config.hot_pixel_count.max(0)).unwrap_or(0);
        let mut hot_pixels = Vec::with_capacity(n_hot);
        for _ in 0..n_hot {
            let x = (rng.next_double() * f64::from(config.sensor_width)) as i32;
            let y = (rng.next_double() * f64::from(config.sensor_height)) as i32;
            let v = if rng.next_double() < 0.5 {
                max_adu
            } else {
                let top = f64::from(max_adu);
                (top.min(
                    config.bias_adu
                        + rng.uniform(0.1, 0.8) * (f64::from(max_adu) - config.bias_adu),
                )) as u16
            };
            hot_pixels.push((x, y, v));
        }

        let n_cold = usize::try_from(config.cold_pixel_count.max(0)).unwrap_or(0);
        let mut cold_pixels = Vec::with_capacity(n_cold);
        for _ in 0..n_cold {
            cold_pixels.push((
                (rng.next_double() * f64::from(config.sensor_width)) as i32,
                (rng.next_double() * f64::from(config.sensor_height)) as i32,
            ));
        }

        Self {
            sky,
            mount,
            clock,
            is_connected: AtomicBool::new(true),
            max_adu,
            hot_pixels,
            cold_pixels,
            axes: Mutex::new(axes),
            injected_faults: Mutex::new(VecDeque::new()),
            render: Mutex::new(RenderBuffers::default()),
            frame_counter: AtomicI64::new(0),
            current_capture: Mutex::new(None),
            capture_ids: AtomicI64::new(0),
            last_truth: Mutex::new(None),
            current_gain: AtomicI32::new(current_gain),
            config,
        }
    }

    fn axes(&self) -> CameraAxes {
        *lock(&self.axes)
    }

    /// Angle of the +RA (East) direction on the sensor for pier side East (degrees): `camera_angle_deg`
    /// until [`Self::rotate_camera`] turns the camera.
    #[must_use]
    pub fn camera_angle_deg(&self) -> f64 {
        self.axes().angle_deg
    }

    /// Turns the camera about the optical axis by `degrees` (e.g. in an off-axis guider), from the next frame on.
    pub fn rotate_camera(&self, degrees: f64) {
        let mut a = lock(&self.axes);
        *a = CameraAxes::new(a.angle_deg + degrees);
    }

    /// True while connected.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        self.is_connected.load(Ordering::SeqCst)
    }

    /// Connects or drops the camera.
    pub fn set_connected(&self, connected: bool) {
        self.is_connected.store(connected, Ordering::SeqCst);
    }

    /// Sensor width, unbinned pixels.
    #[must_use]
    pub fn sensor_width(&self) -> i32 {
        self.config.sensor_width
    }

    /// Sensor height, unbinned pixels.
    #[must_use]
    pub fn sensor_height(&self) -> i32 {
        self.config.sensor_height
    }

    /// Saturation level: `max_adu` of the config clamped to the bit depth.
    #[must_use]
    pub fn max_adu(&self) -> u16 {
        self.max_adu
    }

    /// Gain of the last capture (or the default gain); requests without a gain keep it.
    #[must_use]
    pub fn current_gain(&self) -> i32 {
        self.current_gain.load(Ordering::SeqCst)
    }

    /// Unbinned image scale, arcsec/px.
    #[must_use]
    pub fn pixel_scale(&self) -> f64 {
        self.config.pixel_scale()
    }

    /// Guide optics equivalent of this camera (for engine code needing the image scale).
    #[must_use]
    pub fn optics(&self) -> GuideOptics {
        GuideOptics::new(self.config.focal_length_mm, self.config.pixel_size_um)
    }

    /// Truth of the most recently rendered frame, `None` before the first frame.
    #[must_use]
    pub fn last_frame_truth(&self) -> Option<Arc<FrameTruth>> {
        lock(&self.last_truth).clone()
    }

    /// Number of captures started (including failed ones).
    #[must_use]
    pub fn frame_count(&self) -> i64 {
        self.frame_counter.load(Ordering::SeqCst)
    }

    /// Hot pixel pattern (unbinned sensor coordinates and ADU value).
    #[must_use]
    pub fn hot_pixels(&self) -> &[HotPixel] {
        &self.hot_pixels
    }

    /// Cold (dead) pixel pattern, unbinned sensor coordinates; rendered as 0 ADU.
    #[must_use]
    pub fn cold_pixels(&self) -> &[(i32, i32)] {
        &self.cold_pixels
    }

    /// Queues `count` faults for the next captures.
    pub fn inject_faults(&self, kind: CaptureFault, count: usize) {
        let mut q = lock(&self.injected_faults);
        for _ in 0..count {
            q.push_back(kind);
        }
    }

    async fn capture_impl(
        &self,
        request: CaptureRequest,
        ct: &CancellationToken,
    ) -> Result<GuideFrame, GuideCameraError> {
        if ct.is_cancelled() {
            return Err(GuideCameraError::Cancelled);
        }
        if !self.is_connected() {
            return Err(GuideCameraError::Failed(
                "simulated camera is not connected".to_owned(),
            ));
        }
        let bin = request.binning.max(1);
        if bin > self.config.max_binning {
            return Err(GuideCameraError::Failed(format!(
                "binning {bin} not supported (max {})",
                self.config.max_binning
            )));
        }

        let gain = request.gain.map_or_else(
            || self.current_gain.load(Ordering::SeqCst),
            |g| clamp_gain(&self.config, g),
        );
        self.current_gain.store(gain, Ordering::SeqCst);
        let frame_no = self.frame_counter.fetch_add(1, Ordering::SeqCst) + 1;
        let t0 = self.clock.now_seconds();
        let start_time = self.clock.utc_now();
        let exp_ms = request.exposure_ms.max(0.0);
        let fault = self.next_fault(frame_no);

        let cts = ct.child_token();
        let id = self
            .capture_ids
            .fetch_add(1, Ordering::SeqCst)
            .cast_unsigned();
        *lock(&self.current_capture) = Some((id, cts.clone()));

        let result = self
            .capture_inner(
                &cts, ct, fault, t0, exp_ms, bin, request, frame_no, gain, start_time,
            )
            .await;

        {
            let mut cur = lock(&self.current_capture);
            if cur.as_ref().is_some_and(|(i, _)| *i == id) {
                *cur = None;
            }
        }
        result
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "internal split of the C# method body"
    )]
    async fn capture_inner(
        &self,
        cts: &CancellationToken,
        ct: &CancellationToken,
        fault: Option<CaptureFault>,
        t0: f64,
        exp_ms: f64,
        bin: i32,
        request: CaptureRequest,
        frame_no: i64,
        gain: i32,
        start_time: crate::core::Time,
    ) -> Result<GuideFrame, GuideCameraError> {
        let map_cancel = |_| {
            if ct.is_cancelled() {
                GuideCameraError::Cancelled
            } else {
                GuideCameraError::Failed("simulated exposure aborted".to_owned())
            }
        };
        if fault == Some(CaptureFault::Timeout) {
            self.clock
                .delay(ms(exp_ms + self.config.timeout_ms), cts)
                .await
                .map_err(map_cancel)?;
            return Err(GuideCameraError::Failed(
                "simulated exposure timed out".to_owned(),
            ));
        }

        self.clock
            .delay(ms(exp_ms), cts)
            .await
            .map_err(map_cancel)?;
        if fault == Some(CaptureFault::Failure) {
            return Err(GuideCameraError::Failed(
                "simulated exposure failed".to_owned(),
            ));
        }
        if fault == Some(CaptureFault::Disconnect) {
            self.set_connected(false);
            return Err(GuideCameraError::Failed(
                "simulated camera disconnected".to_owned(),
            ));
        }

        let mut frame = self.render(
            t0,
            exp_ms,
            bin,
            request.subframe,
            frame_no,
            request.offset,
            Some(gain),
        );
        frame.start_time = start_time;
        self.clock
            .delay(ms(self.config.download_ms), cts)
            .await
            .map_err(map_cancel)?;
        Ok(frame)
    }

    /// Converts a sky displacement (arcsec, East/North) to a sensor displacement in binned pixels.
    #[must_use]
    pub fn sky_to_sensor_vector(
        &self,
        v: SkyOffset,
        pier_side: PierSide,
        binning: i32,
    ) -> (f64, f64) {
        let a = self.axes();
        let (mut c, mut s) = (a.cos, a.sin);
        if pier_side == PierSide::West {
            c = -c;
            s = -s;
        }
        let (nx, ny) = if self.config.mirrored {
            (s, -c)
        } else {
            (-s, c)
        };
        let scale = self.config.pixel_scale() * f64::from(binning);
        (
            (v.ra * c + v.dec * nx) / scale,
            (v.ra * s + v.dec * ny) / scale,
        )
    }

    /// Inverse mapping for pier side East and zero pointing error: unbinned sensor position to the sky
    /// offset from the field centre.
    #[must_use]
    pub fn sensor_to_sky(&self, x: f64, y: f64) -> SkyOffset {
        let scale = self.config.pixel_scale();
        let dx = (x - f64::from(self.config.sensor_width - 1) / 2.0) * scale;
        let dy = (y - f64::from(self.config.sensor_height - 1) / 2.0) * scale;
        let a = self.axes();
        let (nx, ny) = if self.config.mirrored {
            (a.sin, -a.cos)
        } else {
            (-a.sin, a.cos)
        };
        SkyOffset::new(dx * a.cos + dy * a.sin, dx * nx + dy * ny)
    }

    /// Frame pixel position (at `binning`) of a sky point at `relative_to_pointing` from the optical axis.
    #[must_use]
    pub fn sky_to_sensor(
        &self,
        relative_to_pointing: SkyOffset,
        pier_side: PierSide,
        binning: i32,
    ) -> GuidePoint {
        let (dx, dy) = self.sky_to_sensor_vector(relative_to_pointing, pier_side, 1);
        let xu = f64::from(self.config.sensor_width - 1) / 2.0 + dx;
        let yu = f64::from(self.config.sensor_height - 1) / 2.0 + dy;
        let off = f64::from(binning - 1) / 2.0;
        GuidePoint::new(
            (xu - off) / f64::from(binning),
            (yu - off) / f64::from(binning),
        )
    }

    /// True (seeing-free) star positions at time `t` for the current pier side.
    #[must_use]
    pub fn star_positions_at(&self, t: f64, binning: i32) -> Vec<StarTruth> {
        let pointing = self.mount.get_pointing_error(t);
        let side = self.mount.pier_side();
        let wb = self.config.sensor_width / binning;
        let hb = self.config.sensor_height / binning;
        self.sky
            .stars
            .iter()
            .enumerate()
            .map(|(i, st)| {
                let p = self.sky_to_sensor(
                    SkyOffset::new(st.east_arcsec, st.north_arcsec) - pointing,
                    side,
                    binning,
                );
                let in_frame = p.x >= 0.0
                    && p.y >= 0.0
                    && p.x <= f64::from(wb - 1)
                    && p.y <= f64::from(hb - 1);
                StarTruth {
                    index: i32::try_from(i).unwrap_or(i32::MAX),
                    x: p.x,
                    y: p.y,
                    no_seeing_x: p.x,
                    no_seeing_y: p.y,
                    flux_electrons: 0.0,
                    magnitude: st.magnitude,
                    in_frame,
                }
            })
            .collect()
    }

    /// Renders a frame for an exposure starting at `t0` seconds without touching the
    /// clock. Used by the capture; public for tests and benchmarks.
    #[must_use]
    #[allow(clippy::too_many_arguments, reason = "1:1 port of the C# signature")]
    pub fn render(
        &self,
        t0: f64,
        exposure_ms: f64,
        binning: i32,
        subframe: IntRect,
        frame_number: i64,
        bias_override: Option<i32>,
        gain: Option<i32>,
    ) -> GuideFrame {
        let b = binning.max(1);
        let wb = self.config.sensor_width / b;
        let hb = self.config.sensor_height / b;
        let full = IntRect::new(0, 0, wb, hb);
        let roi = if subframe.is_empty() {
            full
        } else {
            subframe.intersect(full)
        };
        let mut frame = GuideFrame::new(wb, hb);
        frame.subframe = if subframe.is_empty() {
            IntRect::EMPTY
        } else {
            roi
        };
        frame.bits_per_pixel = self.config.bits_per_pixel;
        frame.binning = b;
        frame.exposure_ms = exposure_ms;
        frame.frame_number = frame_number;

        let mut buffers = lock(&self.render);
        let need = wb as usize * hb as usize;
        if buffers.star_buffer.len() < need {
            buffers.star_buffer = vec![0.0; need];
        } else {
            buffers.star_buffer[..need].fill(0.0);
        }

        let truth = self.render_stars(&mut buffers, t0, exposure_ms, b, wb, roi, frame_number);
        let gain = gain.unwrap_or_else(|| self.current_gain.load(Ordering::SeqCst));
        let bias = bias_override.map_or(self.config.bias_adu, f64::from);
        self.add_noise(
            &mut frame,
            &buffers.star_buffer,
            roi,
            exposure_ms,
            b,
            frame_number,
            bias,
            self.electrons_per_adu(gain),
        );
        self.apply_defects(&mut frame, roi, b);
        *lock(&self.last_truth) = Some(Arc::new(truth));
        drop(buffers);
        frame
    }

    fn next_fault(&self, frame_no: i64) -> Option<CaptureFault> {
        if let Some(f) = lock(&self.injected_faults).pop_front() {
            return Some(f);
        }
        let pf = self.config.exposure_failure_probability;
        let pt = self.config.exposure_timeout_probability;
        if pf <= 0.0 && pt <= 0.0 {
            return None;
        }
        let u = SimRng::from_keys(&[
            i64::from(self.config.noise_seed).cast_unsigned(),
            0xFA17,
            frame_no.cast_unsigned(),
        ])
        .next_double();
        if u < pf {
            return Some(CaptureFault::Failure);
        }
        if u < pf + pt {
            return Some(CaptureFault::Timeout);
        }
        None
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "internal split of the C# method body"
    )]
    fn render_stars(
        &self,
        buffers: &mut RenderBuffers,
        t0: f64,
        exposure_ms: f64,
        b: i32,
        wb: i32,
        roi: IntRect,
        frame_number: i64,
    ) -> FrameTruth {
        let sky = &self.sky.config;
        let exp_sec = exposure_ms / 1000.0;
        let k: i32 = if exp_sec <= 0.0 {
            1
        } else {
            (exp_sec / (sky.seeing_coherence_ms / 1000.0).max(1e-3))
                .ceil()
                .clamp(1.0, f64::from(self.config.max_motion_sub_samples.max(1))) as i32
        };
        let slice = exp_sec / f64::from(k);

        // sample the mount and atmosphere once per sub-sample
        let side = self.mount.pier_side();
        let ku = k as usize;
        let mut pointing = vec![SkyOffset::ZERO; ku];
        let mut transparency = vec![0.0; ku];
        let mut mean_pointing = SkyOffset::ZERO;
        let mut mean_transparency = 0.0;
        for j in 0..ku {
            let tm = t0 + (j as f64 + 0.5) * slice;
            pointing[j] = self.mount.get_pointing_error(tm);
            transparency[j] = self.sky.transparency_at(tm);
            mean_pointing = mean_pointing + pointing[j] * (1.0 / f64::from(k));
            mean_transparency += transparency[j] / f64::from(k);
        }

        let fwhm_px = sky.fwhm_arcsec / (self.config.pixel_scale() * f64::from(b));
        let beta = sky.moffat_beta.max(1.01);
        let alpha = fwhm_px / (2.0 * (2.0f64.powf(1.0 / beta) - 1.0).sqrt());
        let r_cut = alpha * (1e-3f64.powf(1.0 / (1.0 - beta)) - 1.0).sqrt();
        let radius = r_cut.ceil().clamp(3.0, 48.0) as i32;
        let os = if self.config.psf_oversampling > 0 {
            self.config.psf_oversampling
        } else if fwhm_px < 2.5 {
            3
        } else {
            1
        };

        let mut stars = Vec::with_capacity(self.sky.stars.len());
        for (i, st) in self.sky.stars.iter().enumerate() {
            let idx = i32::try_from(i).unwrap_or(i32::MAX);
            let star_sky = SkyOffset::new(st.east_arcsec, st.north_arcsec);
            let rate = 10.0f64.powf(-0.4 * (st.magnitude - self.config.zero_point_magnitude));
            let (mut sx, mut sy, mut sf, mut nx, mut ny, mut px, mut py) =
                (0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
            for j in 0..ku {
                let ta = t0 + j as f64 * slice;
                let seeing = self.sky.seeing_offset(idx, ta, ta + slice.max(1e-6));
                let clean = self.sky_to_sensor(star_sky - pointing[j], side, b);
                let p = self.sky_to_sensor(star_sky - pointing[j] + seeing, side, b);
                let tm = ta + 0.5 * slice;
                let mut flux = if self.sky.is_occluded(idx, tm) {
                    0.0
                } else {
                    rate * slice * transparency[j]
                };
                if exp_sec <= 0.0 {
                    flux = 0.0;
                }
                px += p.x / f64::from(k);
                py += p.y / f64::from(k);
                nx += clean.x / f64::from(k);
                ny += clean.y / f64::from(k);
                sx += p.x * flux;
                sy += p.y * flux;
                sf += flux;
                if flux > 0.0 {
                    render_psf(buffers, p.x, p.y, flux, alpha, beta, radius, os, wb, roi);
                }
            }

            let mx = if sf > 0.0 { sx / sf } else { px };
            let my = if sf > 0.0 { sy / sf } else { py };
            let in_frame = roi.contains_f(mx, my);
            stars.push(StarTruth {
                index: idx,
                x: mx,
                y: my,
                no_seeing_x: nx,
                no_seeing_y: ny,
                flux_electrons: sf,
                magnitude: st.magnitude,
                in_frame,
            });
        }

        FrameTruth {
            frame_number,
            start_sec: t0,
            exposure_ms,
            binning: b,
            pier_side: side,
            mean_pointing_error: mean_pointing,
            transparency: mean_transparency,
            stars,
        }
    }

    /// Conversion gain (electrons per ADU) at a gain setting.
    #[must_use]
    pub fn electrons_per_adu(&self, gain: i32) -> f64 {
        self.config.gain_electrons_per_adu
            / 10.0f64.powf(f64::from(gain) / self.config.gain_units_per_decade.max(1e-6))
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "internal split of the C# method body"
    )]
    fn add_noise(
        &self,
        frame: &mut GuideFrame,
        stars: &[f32],
        roi: IntRect,
        exposure_ms: f64,
        b: i32,
        frame_number: i64,
        bias: f64,
        electrons_per_adu: f64,
    ) {
        let exp_sec = exposure_ms / 1000.0;
        let bf = f64::from(b);
        let base_e = (self.config.sky_background_electrons_per_sec
            + self.config.dark_current_electrons_per_sec)
            * exp_sec
            * bf
            * bf;
        let rn = self.config.read_noise_electrons;
        let rn2 = rn * rn;
        let inv_gain = 1.0 / electrons_per_adu.max(1e-6);
        let base_sigma = (base_e + rn2).sqrt();
        let base_gaussian = base_e >= 20.0;
        // below 20 e⁻ the background is Poisson; one table per frame instead of a Knuth draw (O(mean)) per pixel
        let base_poisson = if !base_gaussian && base_e > 0.0 {
            PoissonTable::new(base_e).ok()
        } else {
            None
        };
        let wb = frame.width as usize;
        let max_val = f64::from(self.max_adu);
        let table = gaussian_table();
        let seed = i64::from(self.config.noise_seed).cast_unsigned();

        let row_fn = |y: i32, row_pixels: &mut [u16]| {
            let mut rng = SimRng::new(hash::combine3(
                seed,
                frame_number.cast_unsigned(),
                i64::from(y).cast_unsigned(),
            ));
            let mut bits: u64 = 0;
            let mut left = 0;
            let row = y as usize * wb;
            for x in roi.left()..=roi.right() {
                if left == 0 {
                    bits = rng.next_u64();
                    left = 4;
                }
                let g = f64::from(table[(bits & 0xFFFF) as usize]);
                bits >>= 16;
                left -= 1;

                let s = f64::from(stars[row + x as usize]);
                let e = if s == 0.0 && base_gaussian {
                    base_e + base_sigma * g
                } else if let (true, Some(p)) = (s == 0.0, base_poisson.as_ref()) {
                    f64::from(p.sample(rng.next_u64())) + rn * g
                } else {
                    let mu = base_e + s;
                    if mu >= 20.0 {
                        mu + (mu + rn2).sqrt() * g
                    } else {
                        f64::from(rng.next_poisson(mu)) + rn * g
                    }
                };

                let adu = bias + e * inv_gain;
                row_pixels[x as usize] = if adu <= 0.0 {
                    0
                } else if adu >= max_val {
                    max_val as u16
                } else {
                    (adu + 0.5) as u16
                };
            }
        };

        let top = roi.top();
        let bottom = roi.bottom();
        let rows = (bottom - top + 1).max(0) as usize;
        let threads = std::thread::available_parallelism()
            .map_or(1, std::num::NonZero::get)
            .min(8);
        let start = top as usize * wb;
        let end = ((bottom + 1) as usize * wb).min(frame.pixels.len());
        if rows == 0 || start >= end {
            return;
        }
        let region = &mut frame.pixels[start..end];
        if threads <= 1 || rows < 64 {
            for (i, row_pixels) in region.chunks_mut(wb).enumerate() {
                row_fn(top + i as i32, row_pixels);
            }
        } else {
            let rows_per = rows.div_ceil(threads);
            std::thread::scope(|scope| {
                for (ci, chunk) in region.chunks_mut(rows_per * wb).enumerate() {
                    let row_fn = &row_fn;
                    scope.spawn(move || {
                        for (i, row_pixels) in chunk.chunks_mut(wb).enumerate() {
                            row_fn(top + (ci * rows_per + i) as i32, row_pixels);
                        }
                    });
                }
            });
        }
    }

    fn apply_defects(&self, frame: &mut GuideFrame, roi: IntRect, b: i32) {
        for &(x, y, v) in &self.hot_pixels {
            let (bx, by) = (x / b, y / b);
            if roi.contains(bx, by) && bx < frame.width && by < frame.height {
                let cur = frame.get(bx, by);
                frame.set(bx, by, cur.max(v));
            }
        }
        for &(x, y) in &self.cold_pixels {
            let (bx, by) = (x / b, y / b);
            if roi.contains(bx, by) && bx < frame.width && by < frame.height {
                frame.set(bx, by, 0);
            }
        }
    }
}

fn ms(v: f64) -> Duration {
    Duration::from_secs_f64((v / 1000.0).max(0.0))
}

fn clamp_gain(config: &CameraSimConfig, gain: i32) -> i32 {
    gain.clamp(
        config.gain_min.min(config.gain_max),
        config.gain_min.max(config.gain_max),
    )
}

#[allow(clippy::too_many_arguments, reason = "1:1 port of the C# method")]
fn render_psf(
    buffers: &mut RenderBuffers,
    cx: f64,
    cy: f64,
    flux: f64,
    alpha: f64,
    beta: f64,
    radius: i32,
    os: i32,
    wb: i32,
    roi: IntRect,
) {
    let ix = cx.round_ties_even() as i32;
    let iy = cy.round_ties_even() as i32;
    let x0 = (ix - radius).max(roi.left());
    let x1 = (ix + radius).min(roi.right());
    let y0 = (iy - radius).max(roi.top());
    let y1 = (iy + radius).min(roi.bottom());

    // normalise over the full (unclipped) window so clipping at the edge loses flux like a real sensor
    let n = 2 * radius + 1;
    let nu = n as usize;
    if buffers.psf_weights.len() < nu * nu {
        buffers.psf_weights = vec![0.0; nu * nu];
    }
    let inv2 = 1.0 / (alpha * alpha);
    #[allow(clippy::float_cmp, reason = "C# compares the configured beta exactly")]
    let beta3 = beta == 3.0;
    let mut sum = 0.0;
    for yy in 0..n {
        let py = f64::from(iy - radius + yy) - cy;
        for xx in 0..n {
            let pxc = f64::from(ix - radius + xx) - cx;
            let mut w = 0.0;
            for sy in 0..os {
                let dy = py + (f64::from(sy) + 0.5) / f64::from(os) - 0.5;
                for sx in 0..os {
                    let dx = pxc + (f64::from(sx) + 0.5) / f64::from(os) - 0.5;
                    let q = 1.0 / (1.0 + (dx * dx + dy * dy) * inv2);
                    w += if beta3 { q * q * q } else { q.powf(beta) };
                }
            }
            buffers.psf_weights[(yy * n + xx) as usize] = w;
            sum += w;
        }
    }

    if sum <= 0.0 {
        return;
    }
    let scale = flux / sum;
    for y in y0..=y1 {
        let row = i64::from(y) * i64::from(wb);
        let wrow = i64::from(y - (iy - radius)) * i64::from(n) - i64::from(ix - radius);
        for x in x0..=x1 {
            buffers.star_buffer[(row + i64::from(x)) as usize] +=
                (buffers.psf_weights[(wrow + i64::from(x)) as usize] * scale) as f32;
        }
    }
}

impl CameraSource for SimulatedCamera {
    fn name(&self) -> String {
        self.config.name.clone()
    }

    fn is_connected(&self) -> bool {
        self.is_connected.load(Ordering::SeqCst)
    }

    fn sensor_width(&self) -> i32 {
        self.config.sensor_width
    }

    fn sensor_height(&self) -> i32 {
        self.config.sensor_height
    }

    fn pixel_size_um(&self) -> f64 {
        self.config.pixel_size_um
    }

    fn max_binning(&self) -> i32 {
        self.config.max_binning
    }

    fn max_adu(&self) -> u16 {
        self.max_adu
    }

    fn bits_per_pixel(&self) -> i32 {
        self.config.bits_per_pixel
    }

    fn gain_range(&self) -> Option<GainRange> {
        Some(GainRange {
            gain_min: Some(self.config.gain_min),
            gain_max: Some(self.config.gain_max),
            current_gain: Some(self.current_gain.load(Ordering::SeqCst)),
        })
    }

    fn capture<'a>(
        &'a self,
        req: CaptureRequest,
        ct: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<GuideFrame, GuideCameraError>> {
        Box::pin(self.capture_impl(req, ct))
    }

    fn abort(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let cur = lock(&self.current_capture).as_ref().map(|(_, t)| t.clone());
            if let Some(t) = cur {
                t.cancel();
            }
        })
    }

    fn reconnect<'a>(
        &'a self,
        ct: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), GuideCameraError>> {
        Box::pin(async move {
            if ct.is_cancelled() {
                return Err(GuideCameraError::Cancelled);
            }
            self.set_connected(true);
            Ok(())
        })
    }
}
