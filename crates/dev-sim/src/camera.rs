// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Simulated cameras (main and guide) rendering the synthetic star field.

use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::frame::{FramePool, RawFrame, SensorType};
use ferrosky_equipment::{
    CameraActivity, CameraCaps, CameraDriver, CameraStatus, DeviceProperty, ExposureRequest,
    GuideDirection, PropertyType, RangeCaps, StreamRequest, SubFrame,
};

use crate::auxiliary::SimFlatDevice;
use crate::config::{CameraCfg, FilterCfg, SkyCfg};
use crate::starfield::{
    Cfa, Projection, RenderParams, RenderStar, ZERO_POINT_E_S_80MM, catalog_stars, render,
};
use crate::world::SimWorld;

const GAIN_MAX: i32 = 500;
const GAIN_DEFAULT: i32 = 100;
const OFFSET_MAX: i32 = 100;
const OFFSET_DEFAULT: i32 = 30;
const READOUT_MODES: [&str; 2] = ["Normal", "Low noise"];

/// Everything needed to render one frame.
#[derive(Clone, Debug)]
pub struct FrameJob {
    /// Sensor and optics.
    pub cam: CameraCfg,
    /// Sky model.
    pub sky: SkyCfg,
    /// Catalogue seed.
    pub seed: u64,
    /// Noise seed (varies per frame).
    pub noise_seed: u64,
    /// J2000 pointing, degrees.
    pub ra_deg: f64,
    /// J2000 pointing, degrees.
    pub dec_deg: f64,
    /// Total rotation of the camera on the sky, degrees.
    pub rotation_deg: f64,
    /// Focuser distance from best focus in steps (filter offset included).
    pub focus_error_steps: f64,
    /// Filter in the beam.
    pub filter: FilterCfg,
    /// Sensor temperature.
    pub temp_c: f64,
    /// Gain.
    pub gain: i32,
    /// Offset.
    pub offset: i32,
    /// Binning.
    pub bin: u8,
    /// Readout mode index.
    pub readout_mode: u32,
    /// Shutter open.
    pub light: bool,
    /// Illuminated panel in front of the sensor, fraction of maximum brightness.
    pub panel_illumination: Option<f64>,
    /// Sub-frame in binned pixels.
    pub subframe: Option<SubFrame>,
    /// Exposure time.
    pub duration: Duration,
    /// Noise multiplier.
    pub noise_scale: f32,
    /// Exposure start.
    pub start: jiff::Timestamp,
}

/// Electrons per ADU at `gain`.
#[must_use]
pub fn e_per_adu(cam: &CameraCfg, gain: i32) -> f64 {
    cam.full_well_e / f64::from(1u32 << cam.bit_depth) * 10f64.powf(-f64::from(gain) / 200.0)
}

/// Uniform background electrons per output pixel: a flat panel in front of the sensor, or
/// the sky through an open shutter.
fn background_electrons(job: &FrameJob, t: f64, bin: usize, resp_sum: f64) -> f64 {
    let cam = &job.cam;
    let pixels = (bin * bin) as f64;
    if let Some(level) = job.panel_illumination {
        // A uniform source at nominal gain reaches half the well in roughly one second
        // at half panel output through a clear (L) filter, whose responses sum to 1.
        // Narrower filters and pixel binning scale the signal.
        e_per_adu(cam, GAIN_DEFAULT)
            * f64::from((1u32 << cam.bit_depth) - 1)
            * level
            * t
            * pixels
            * resp_sum
    } else if job.light {
        let aperture_factor = (cam.aperture_mm / 80.0).powi(2);
        job.sky.sky_e_per_arcsec2_s
            * aperture_factor
            * cam.scale_arcsec_px().powi(2)
            * pixels
            * resp_sum
            * t
    } else {
        0.0
    }
}

/// Give the light of the panel a colour, as the RGGB cells of the sensor see it.
fn tint(pixels: &mut [u16], params: &RenderParams, [red, green, blue]: [f32; 3]) {
    let max = f32::from(params.max_adu);
    for (y, row) in pixels.chunks_mut(params.width.max(1)).enumerate() {
        for (x, value) in row.iter_mut().enumerate() {
            let gain = match ((x + params.origin.0) % 2, (y + params.origin.1) % 2) {
                (0, 0) => red,
                (1, 1) => blue,
                _ => green,
            };
            *value = (f32::from(*value) * gain).min(max) as u16;
        }
    }
}

/// Render one frame from the job into a pooled buffer.
#[must_use]
pub fn render_frame(job: &FrameJob, pool: &FramePool) -> RawFrame {
    let cam = &job.cam;
    let bin = usize::from(job.bin.max(1));
    let (full_w, full_h) = (cam.width as usize / bin, cam.height as usize / bin);
    let sub = job.subframe.unwrap_or(SubFrame {
        x: 0,
        y: 0,
        width: full_w as u32,
        height: full_h as u32,
    });
    let (w, h) = (sub.width as usize, sub.height as usize);
    let t = job.duration.as_secs_f64();
    let scale = cam.scale_arcsec_px();
    let aperture_factor = (cam.aperture_mm / 80.0).powi(2);
    let resp = job.filter.response;
    let resp_sum = f64::from(resp.iter().sum::<f32>());
    let cfa = (cam.color && bin == 1).then_some(Cfa::RGGB);

    // Electrons per output pixel.
    let dark = cam.dark_current_e_s * 2f64.powf(job.temp_c / 6.0) * t * (bin * bin) as f64;
    let sky_e = background_electrons(job, t, bin, resp_sum);

    let mut stars = Vec::new();
    if job.light && job.panel_illumination.is_none() {
        let radius =
            0.5 * (f64::from(cam.width).hypot(f64::from(cam.height))) * scale / 3600.0 * 1.02;
        let proj = Projection {
            ra0: job.ra_deg.to_radians(),
            dec0: job.dec_deg.to_radians(),
            scale_arcsec_px: scale,
            rotation: job.rotation_deg.to_radians(),
            cx: f64::from(cam.width) * 0.5,
            cy: f64::from(cam.height) * 0.5,
        };
        let defocus = job.focus_error_steps.abs() * job.sky.defocus_arcsec_per_step;
        let fwhm_arcsec = job.sky.seeing_fwhm_arcsec.hypot(defocus);
        let fwhm_px = ((fwhm_arcsec / scale).hypot(cam.blur_px) / bin as f64) as f32;
        let zp = ZERO_POINT_E_S_80MM * aperture_factor * t;
        let (ox, oy) = (f64::from(sub.x), f64::from(sub.y));
        let binf = bin as f64;
        for s in catalog_stars(job.seed, &job.sky, job.ra_deg, job.dec_deg, radius) {
            let Some((x, y)) = proj.project(s.ra_deg, s.dec_deg) else {
                continue;
            };
            let (x, y) = (x / binf - ox, y / binf - oy);
            let wgt = [
                s.color[0] * resp[0],
                s.color[1] * resp[1],
                s.color[2] * resp[2],
            ];
            let total = wgt.iter().sum::<f32>();
            if total <= 0.0 {
                continue;
            }
            let flux = zp * 10f64.powf(-0.4 * f64::from(s.mag)) * f64::from(total);
            let k = 3.0 / total;
            stars.push(RenderStar {
                x: x as f32,
                y: y as f32,
                flux_e: flux as f32,
                fwhm_px,
                color: [wgt[0] * k, wgt[1] * k, wgt[2] * k],
            });
        }
    }

    let bd = cam.bit_depth;
    let params = RenderParams {
        width: w,
        height: h,
        cfa,
        origin: (sub.x as usize, sub.y as usize),
        max_adu: ((1u32 << bd) - 1) as u16,
        bias_adu: ((20 + job.offset) as f32) * 2f32.powi(i32::from(bd) - 12),
        e_per_adu: e_per_adu(cam, job.gain) as f32,
        read_noise_e: (cam.read_noise_e * if job.readout_mode == 1 { 0.6 } else { 1.0 }) as f32,
        background_e: (dark + sky_e) as f32,
        noise_scale: job.noise_scale,
        seed: job.noise_seed,
    };
    let mut px = pool.acquire(w * h);
    render(&params, &stars, px.as_mut_slice());
    if cfa.is_some() && job.panel_illumination.is_some() {
        tint(px.as_mut_slice(), &params, cam.panel_color);
    }
    RawFrame {
        width: w as u32,
        height: h as u32,
        bit_depth: bd,
        pixels: px.freeze(),
        sensor_type: if cfa.is_some() {
            SensorType::Rggb
        } else {
            SensorType::Monochrome
        },
        // The mosaic phase follows the sub-frame origin (binning disables the mosaic).
        bayer_offset: if cfa.is_some() {
            ((sub.x & 1) as u8, (sub.y & 1) as u8)
        } else {
            (0, 0)
        },
        exposure_start: job.start,
        exposure_duration: job.duration,
    }
}

struct Running {
    started: Instant,
    ready_at: Instant,
    job: FrameJob,
}

/// Different frames of a stream. Drawing stars is slower than a real camera, so a stream repeats
/// a few prepared frames that differ in their noise.
const STREAM_FRAMES: u64 = 4;
/// A reader that falls behind by more than this loses the frames, like the buffer of a camera.
const STREAM_BUFFER: Duration = Duration::from_millis(200);

struct Stream {
    frames: Vec<RawFrame>,
    next: usize,
    due: Instant,
    /// Start of the exposure that is due.
    start: jiff::Timestamp,
    duration: Duration,
}

/// Camera driver over the shared world; also serves as the guide camera.
pub struct SimCamera {
    clock: Arc<dyn ferrosky_core::clock::Clock>,
    world: Arc<SimWorld>,
    panel: Option<SimFlatDevice>,
    cam: CameraCfg,
    guide: bool,
    connected: bool,
    gain: i32,
    offset: i32,
    bin: u8,
    readout: u32,
    usb_limit: i32,
    dew: bool,
    cooler: bool,
    target_c: f64,
    temp_c: f64,
    temp_at: Instant,
    fan_speed: i64,
    noise_level: f64,
    running: Option<Running>,
    stream: Option<Stream>,
}

impl SimCamera {
    /// Main camera (`guide == false`) or guide camera.
    #[must_use]
    pub fn new(world: Arc<SimWorld>, guide: bool) -> Self {
        let cam = if guide {
            world.cfg.guide_camera.clone()
        } else {
            world.cfg.camera.clone()
        };
        Self {
            clock: Arc::new(ferrosky_core::clock::SystemClock),
            temp_c: cam.ambient_c,
            cam,
            world,
            panel: None,
            guide,
            connected: false,
            gain: GAIN_DEFAULT,
            offset: OFFSET_DEFAULT,
            bin: 1,
            readout: 0,
            usb_limit: 50,
            dew: false,
            cooler: false,
            target_c: -10.0,
            temp_at: Instant::now(),
            fan_speed: 2,
            noise_level: 1.0,
            running: None,
            stream: None,
        }
    }

    // Exposure duration still uses monotonic time even when the observing clock is stepped.
    pub(super) fn with_clock(mut self, clock: Arc<dyn ferrosky_core::clock::Clock>) -> Self {
        self.clock = clock;
        self
    }

    pub(super) fn with_panel(mut self, panel: SimFlatDevice) -> Self {
        self.panel = Some(panel);
        self
    }

    fn check(&self) -> DeviceResult<()> {
        if self.connected {
            Ok(())
        } else {
            Err(DeviceError::not_connected())
        }
    }

    /// Nothing runs, and the sub-frame is on the sensor.
    fn check_free(&self, subframe: Option<SubFrame>) -> DeviceResult<()> {
        if self.running.is_some() || self.stream.is_some() {
            return Err(DeviceError::busy("an exposure is running"));
        }
        if let Some(s) = subframe {
            let (fw, fh) = (
                self.cam.width / u32::from(self.bin),
                self.cam.height / u32::from(self.bin),
            );
            if s.width == 0 || s.height == 0 || s.x + s.width > fw || s.y + s.height > fh {
                return Err(DeviceError::invalid("sub-frame outside the sensor"));
            }
        }
        Ok(())
    }

    fn cooled(&self) -> bool {
        !self.guide
    }

    fn update_temperature(&mut self) {
        let now = Instant::now();
        let dt = now.saturating_duration_since(self.temp_at).as_secs_f64();
        self.temp_at = now;
        if !self.cooled() {
            return;
        }
        let goal = if self.cooler {
            self.target_c.max(self.cam.ambient_c - self.cam.max_delta_c)
        } else {
            self.cam.ambient_c
        };
        let rate = if self.cooler {
            self.cam.cooling_rate_c_s
        } else {
            self.cam.cooling_rate_c_s * 0.25
        };
        let step = rate * dt;
        let d = goal - self.temp_c;
        self.temp_c = if d.abs() <= step {
            goal
        } else {
            self.temp_c + step.copysign(d)
        };
    }

    fn job(&mut self, req: &ExposureRequest) -> FrameJob {
        let (pointing, turn) = {
            let mut m = self.world.mount.lock();
            (m.pointing_j2000(), m.camera_turn_deg())
        };
        let (filter, focus_error) = {
            let f = self.world.filter.lock().current().clone();
            let pos = self.world.focuser.lock().position();
            let best = self.world.focuser.lock().best_focus();
            (f.clone(), f64::from(pos - (best + f.focus_offset)))
        };
        FrameJob {
            cam: self.cam.clone(),
            sky: self.world.sky_now(),
            seed: self.world.cfg.seed,
            noise_seed: 0,
            ra_deg: pointing.ra.deg(),
            dec_deg: pointing.dec.deg(),
            rotation_deg: self.cam.rotation_deg + turn,
            focus_error_steps: focus_error,
            filter,
            temp_c: self.temp_c,
            gain: self.gain,
            offset: self.offset,
            bin: self.bin,
            readout_mode: self.readout,
            light: req.light,
            panel_illumination: req
                .light
                .then(|| self.panel.as_ref()?.illumination())
                .flatten(),
            subframe: req.subframe,
            duration: req.duration,
            noise_scale: self.noise_level as f32,
            start: self.clock.now(),
        }
    }
}

fn int_range(min: i32, max: i32, default: i32) -> RangeCaps {
    RangeCaps {
        can_set: true,
        min,
        max,
        default,
        presets: Vec::new(),
    }
}

impl CameraDriver for SimCamera {
    async fn connect(&mut self) -> DeviceResult<()> {
        self.connected = true;
        self.temp_at = Instant::now();
        Ok(())
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.connected = false;
        self.running = None;
        self.stream = None;
        Ok(())
    }

    async fn capabilities(&mut self) -> DeviceResult<CameraCaps> {
        let c = &self.cam;
        let cooled = self.cooled();
        Ok(CameraCaps {
            width: c.width,
            height: c.height,
            pixel_size_um: c.pixel_size_um,
            bit_depth: c.bit_depth,
            sensor_type: if c.color {
                SensorType::Rggb
            } else {
                SensorType::Monochrome
            },
            bayer_offset: (0, 0),
            max_bin: c.max_bin,
            binning_modes: (1..=c.max_bin).collect(),
            has_shutter: c.mechanical_shutter.unwrap_or(cooled),
            can_set_temperature: cooled,
            has_dew_heater: cooled,
            gain: int_range(0, GAIN_MAX, GAIN_DEFAULT),
            offset: int_range(0, OFFSET_MAX, OFFSET_DEFAULT),
            usb_limit: int_range(0, 100, 50),
            readout_modes: READOUT_MODES.iter().map(|s| (*s).to_string()).collect(),
            exposure_min_s: 0.0001,
            exposure_max_s: 3600.0,
            electrons_per_adu: e_per_adu(c, GAIN_DEFAULT),
            can_subframe: true,
            can_pulse_guide: true,
            sensor_name: if self.guide {
                "Ferrosky Sim Guide CMOS".into()
            } else {
                "Ferrosky Sim CMOS".into()
            },
        })
    }

    async fn status(&mut self) -> DeviceResult<CameraStatus> {
        self.check()?;
        self.update_temperature();
        let cooled = self.cooled();
        Ok(CameraStatus {
            state: CameraActivity::Idle,
            temperature_c: cooled.then_some(self.temp_c),
            cooler_on: cooled && self.cooler,
            cooler_power_pct: (cooled && self.cooler).then(|| {
                ((self.cam.ambient_c - self.temp_c) / self.cam.max_delta_c * 100.0)
                    .clamp(0.0, 100.0)
            }),
            target_temperature_c: (cooled && self.cooler).then_some(self.target_c),
            at_target_temperature: cooled
                && self.cooler
                && (self.temp_c - self.target_c).abs() < 0.3,
            gain: Some(self.gain),
            offset: Some(self.offset),
            usb_limit: Some(self.usb_limit),
            binning: self.bin,
            readout_mode: Some(self.readout),
            dew_heater_on: self.dew,
            ..CameraStatus::default()
        })
    }

    async fn start_exposure(&mut self, req: &ExposureRequest) -> DeviceResult<()> {
        self.check()?;
        self.check_free(req.subframe)?;
        self.update_temperature();
        let job = self.job(req);
        let now = Instant::now();
        self.running = Some(Running {
            started: now,
            ready_at: now + req.duration,
            job,
        });
        Ok(())
    }

    async fn image_ready(&mut self) -> DeviceResult<bool> {
        self.check()?;
        Ok(self
            .running
            .as_ref()
            .is_some_and(|r| Instant::now() >= r.ready_at))
    }

    async fn download(&mut self, pool: &FramePool) -> DeviceResult<RawFrame> {
        self.check()?;
        let Some(mut run) = self.running.take() else {
            return Err(DeviceError::new(
                ErrorKind::Conflict,
                "no exposure to download",
            ));
        };
        // Vary only the noise per frame; the catalogue seed keeps the star field stable so
        // stars stay put between frames (guiding depends on it).
        run.job.noise_seed ^= self
            .world
            .next_frame_id()
            .wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let _ = run.started;
        let pool = pool.clone();
        let job = run.job;
        tokio::task::spawn_blocking(move || render_frame(&job, &pool))
            .await
            .map_err(|e| DeviceError::new(ErrorKind::Internal, format!("render task failed: {e}")))
    }

    async fn abort_exposure(&mut self) -> DeviceResult<()> {
        self.running = None;
        Ok(())
    }

    async fn start_stream(&mut self, req: &StreamRequest) -> DeviceResult<()> {
        self.check()?;
        self.check_free(req.subframe)?;
        self.update_temperature();
        let job = self.job(&ExposureRequest {
            duration: req.duration,
            light: true,
            subframe: req.subframe,
        });
        let first = self.world.next_frame_id();
        // Not from the pool: these buffers live as long as the stream.
        let pool = FramePool::new(0);
        let frames = tokio::task::spawn_blocking(move || {
            (0..STREAM_FRAMES)
                .map(|n| {
                    let mut job = job.clone();
                    job.noise_seed ^= (first + n).wrapping_mul(0x9E37_79B9_7F4A_7C15);
                    render_frame(&job, &pool)
                })
                .collect()
        })
        .await
        .map_err(|e| DeviceError::new(ErrorKind::Internal, format!("render task failed: {e}")))?;
        self.stream = Some(Stream {
            frames,
            next: 0,
            due: Instant::now() + req.duration,
            start: self.clock.now(),
            duration: req.duration,
        });
        Ok(())
    }

    async fn next_stream_frame(&mut self, _pool: &FramePool) -> DeviceResult<RawFrame> {
        self.check()?;
        let Some(stream) = &mut self.stream else {
            return Err(DeviceError::new(
                ErrorKind::Conflict,
                "no stream is running",
            ));
        };
        tokio::time::sleep_until(stream.due.into()).await;
        // Frames that became due during a late wake-up follow at once.
        let late = stream.due.elapsed();
        if late > STREAM_BUFFER {
            stream.due += late;
            stream.start = self.clock.now();
        }
        let mut frame = stream.frames[stream.next % stream.frames.len()].clone();
        frame.exposure_start = stream.start;
        stream.next += 1;
        stream.due += stream.duration;
        stream.start = stream
            .start
            .checked_add(stream.duration)
            .unwrap_or(stream.start);
        Ok(frame)
    }

    async fn stop_stream(&mut self) -> DeviceResult<()> {
        self.stream = None;
        Ok(())
    }

    async fn set_gain(&mut self, gain: i32) -> DeviceResult<()> {
        self.check()?;
        if !(0..=GAIN_MAX).contains(&gain) {
            return Err(DeviceError::invalid("gain out of range"));
        }
        self.gain = gain;
        Ok(())
    }

    async fn set_offset(&mut self, offset: i32) -> DeviceResult<()> {
        self.check()?;
        if !(0..=OFFSET_MAX).contains(&offset) {
            return Err(DeviceError::invalid("offset out of range"));
        }
        self.offset = offset;
        Ok(())
    }

    async fn set_binning(&mut self, bin: u8) -> DeviceResult<()> {
        self.check()?;
        if bin == 0 || bin > self.cam.max_bin {
            return Err(DeviceError::invalid("binning not supported"));
        }
        self.bin = bin;
        Ok(())
    }

    async fn set_readout_mode(&mut self, mode: u32) -> DeviceResult<()> {
        self.check()?;
        if mode as usize >= READOUT_MODES.len() {
            return Err(DeviceError::invalid("readout mode unknown"));
        }
        self.readout = mode;
        Ok(())
    }

    async fn set_usb_limit(&mut self, limit: i32) -> DeviceResult<()> {
        self.check()?;
        if !(0..=100).contains(&limit) {
            return Err(DeviceError::invalid("USB limit out of range"));
        }
        self.usb_limit = limit;
        Ok(())
    }

    async fn set_dew_heater(&mut self, on: bool) -> DeviceResult<()> {
        self.check()?;
        if !self.cooled() {
            return Err(DeviceError::not_supported("dew heater"));
        }
        self.dew = on;
        Ok(())
    }

    async fn set_cooler(&mut self, on: bool) -> DeviceResult<()> {
        self.check()?;
        if !self.cooled() {
            return Err(DeviceError::not_supported("cooler"));
        }
        self.update_temperature();
        self.cooler = on;
        Ok(())
    }

    async fn set_target_temperature(&mut self, celsius: f64) -> DeviceResult<()> {
        self.check()?;
        if !self.cooled() {
            return Err(DeviceError::not_supported("cooling"));
        }
        if !celsius.is_finite() {
            return Err(DeviceError::invalid("temperature must be finite"));
        }
        self.update_temperature();
        self.target_c = celsius;
        Ok(())
    }

    async fn pulse_guide(
        &mut self,
        direction: GuideDirection,
        duration: Duration,
    ) -> DeviceResult<()> {
        self.check()?;
        self.world.mount.lock().pulse(direction, duration)?;
        tokio::time::sleep(duration).await;
        Ok(())
    }

    async fn properties(&mut self) -> DeviceResult<Vec<DeviceProperty>> {
        Ok(vec![
            DeviceProperty {
                name: "fanSpeed".into(),
                label: "Fan speed".into(),
                ty: PropertyType::Integer,
                value: serde_json::json!(self.fan_speed),
                writable: true,
                min: Some(0.0),
                max: Some(3.0),
                step: Some(1.0),
                choices: None,
                unit: None,
            },
            DeviceProperty {
                name: "noiseLevel".into(),
                label: "Noise level".into(),
                ty: PropertyType::Number,
                value: serde_json::json!(self.noise_level),
                writable: true,
                min: Some(0.0),
                max: Some(5.0),
                step: Some(0.1),
                choices: None,
                unit: Some("x".into()),
            },
        ])
    }

    async fn set_properties(
        &mut self,
        values: serde_json::Map<String, serde_json::Value>,
    ) -> DeviceResult<()> {
        // Validate everything first so a bad entry changes nothing.
        let mut fan = None;
        let mut noise = None;
        for (k, v) in &values {
            match k.as_str() {
                "fanSpeed" => match v.as_i64() {
                    Some(n) if (0..=3).contains(&n) => fan = Some(n),
                    _ => return Err(DeviceError::invalid("fanSpeed must be an integer 0..=3")),
                },
                "noiseLevel" => match v.as_f64() {
                    Some(x) if (0.0..=5.0).contains(&x) => noise = Some(x),
                    _ => return Err(DeviceError::invalid("noiseLevel must be a number 0..=5")),
                },
                other => return Err(DeviceError::invalid(format!("unknown property {other}"))),
            }
        }
        if let Some(n) = fan {
            self.fan_speed = n;
        }
        if let Some(x) = noise {
            self.noise_level = x;
        }
        Ok(())
    }
}
