// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyGuider/DirectGuider.cs

//! Direct guider: dithers as mount pulses without a guide camera. Port of `reference/pins/NINA.Equipment/Equipment/MyGuider/DirectGuider.cs`.
//!
//! "Mount Dither" for mounts that track well enough without guiding: there are no guide frames,
//! no corrections and no calibration. A dither picks a new target offset around the original
//! pointing ([`DitherOffsetSelector`]) and moves there with one RA and one Dec pulse, timed from
//! the image scale of the main camera and the mount's guide rates (0.5× sidereal when the
//! mount reports none), then waits the settle time and while the mount still pulse-guides.
//!
//! Differences to NINA: the mount actor serialises pulses, so RA and Dec run one after the
//! other and each completes when the mount reports it done (NINA starts both and waits for the
//! longer); the minimum dither comes from the [`DirectGuiderConfig`] (NINA
//! `MountDitherMinimumPixels`); notifications replace NINA's toasts.

use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrosky_core::CancellationToken;
use ferrosky_core::meta::RmsMeta;
use ferrosky_equipment::{GuideDirection, MountHandle};
use futures::future::BoxFuture;
use jiff::Timestamp;
use parking_lot::Mutex;
use tokio::sync::{broadcast, watch};

use crate::dither_offset::{DitherOffset, DitherOffsetSelector, normalize_minimum};
use crate::{
    CalibrationInfo, DitherSpec, GuideFrameSnapshot, GuideStepRecord, Guider, GuiderError,
    GuiderNotification, GuiderSource, GuiderState, GuiderStatus, SettleReport, SettleSpec,
    StarSelection,
};

/// Sidereal rate, arcseconds per second (NINA `SIDEREAL_RATE_ARCSECONDS_PER_SECOND`).
pub const SIDEREAL_RATE_ARCSEC_PER_SEC: f64 = 15.041;

/// Arcseconds per pixel per µm/mm (NINA `ArcSecPerPixConversionFactor`, 180/π·3600/1000).
const ARCSEC_PER_PIX_FACTOR: f64 = 180.0 / std::f64::consts::PI * 3600.0 / 1000.0;

/// Poll interval while the mount still reports pulse guiding.
const PULSE_GUIDING_POLL: Duration = Duration::from_millis(100);

/// Image scale, ″/px (NINA `AstroUtil.ArcsecPerPixel`).
#[must_use]
pub fn arcsec_per_pixel(pixel_size_um: f64, focal_length_mm: f64) -> f64 {
    pixel_size_um / focal_length_mm * ARCSEC_PER_PIX_FACTOR
}

/// A guide rate in arcsec/s, 0.5× sidereal when unknown (C# `ToNormalizedGuideRate`).
#[must_use]
pub fn normalized_guide_rate(arcsec_per_sec: Option<f64>) -> f64 {
    match arcsec_per_sec {
        Some(r) if r.is_finite() && r > 0.0 => r,
        _ => SIDEREAL_RATE_ARCSEC_PER_SEC / 2.0,
    }
}

/// Construction parameters of a [`DirectGuider`].
#[derive(Clone)]
pub struct DirectGuiderConfig {
    /// The mount slot.
    pub mount: Option<MountHandle>,
    /// Main camera pixel size, µm (NINA `CameraSettings.PixelSize`).
    pub pixel_size_um: f64,
    /// Main telescope focal length, mm (NINA `TelescopeSettings.FocalLength`).
    pub focal_length_mm: f64,
    /// Smallest move of a dither, pixels (NINA `MountDitherMinimumPixels`; 0 = none).
    pub minimum_dither_pixels: f64,
}

/// One dither move (C# `GuidePulses`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DitherPulses {
    /// RA direction.
    pub west_east: GuideDirection,
    /// Dec direction.
    pub north_south: GuideDirection,
    /// RA duration.
    pub west_east_duration: Duration,
    /// Dec duration.
    pub north_south_duration: Duration,
}

struct State {
    connected: bool,
    guiding: bool,
    previous: DitherOffset,
    selector: DitherOffsetSelector,
    watcher: Option<CancellationToken>,
}

struct Inner {
    cfg: Mutex<DirectGuiderConfig>,
    state: Mutex<State>,
    status: watch::Sender<GuiderStatus>,
    notes: broadcast::Sender<GuiderNotification>,
}

/// Dithering by direct mount pulses (C# `DirectGuider`, "Mount Dither").
#[derive(Clone)]
pub struct DirectGuider {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for DirectGuider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DirectGuider")
            .field("state", &self.inner.status.borrow().state)
            .finish_non_exhaustive()
    }
}

impl DirectGuider {
    /// A disconnected direct guider.
    #[must_use]
    pub fn new(config: DirectGuiderConfig) -> Self {
        Self::with_selector(config, DitherOffsetSelector::new())
    }

    /// With a given offset selector (tests).
    #[must_use]
    pub fn with_selector(config: DirectGuiderConfig, selector: DitherOffsetSelector) -> Self {
        let (status, _) = watch::channel(GuiderStatus {
            source: GuiderSource::Direct,
            camera_name: Some("Mount Dither".into()),
            ..GuiderStatus::default()
        });
        let (notes, _) = broadcast::channel(64);
        Self {
            inner: Arc::new(Inner {
                cfg: Mutex::new(config),
                state: Mutex::new(State {
                    connected: false,
                    guiding: false,
                    previous: DitherOffset::default(),
                    selector,
                    watcher: None,
                }),
                status,
                notes,
            }),
        }
    }

    /// Replaces the configuration (equipment or optics change).
    pub fn set_config(&self, config: DirectGuiderConfig) {
        *self.inner.cfg.lock() = config;
        self.inner.publish();
    }

    /// The image scale (″/px) the dithers use; `None` without optics.
    #[must_use]
    pub fn pixel_scale(&self) -> Option<f64> {
        self.inner.pixel_scale()
    }

    /// Informational duration of a typical dither (C# `DirectGuideDuration`): `pixels` at the
    /// faster of the two guide rates, seconds.
    #[must_use]
    pub fn direct_guide_duration_s(&self, pixels: f64) -> Option<f64> {
        let scale = self.inner.pixel_scale()?;
        let (we, ns) = self.inner.guide_rates();
        Some(pixels * scale / we.max(ns))
    }
}

impl Inner {
    fn pixel_scale(&self) -> Option<f64> {
        let c = self.cfg.lock();
        let s = arcsec_per_pixel(c.pixel_size_um, c.focal_length_mm);
        (s.is_finite() && s > 0.0).then_some(s)
    }

    fn mount(&self) -> Option<MountHandle> {
        self.cfg.lock().mount.clone()
    }

    /// West–east and north–south guide rates, arcsec/s.
    fn guide_rates(&self) -> (f64, f64) {
        let status = self.mount().and_then(|m| m.state().status);
        let rate = |m: Option<f64>| m.map(|x| x * SIDEREAL_RATE_ARCSEC_PER_SEC);
        (
            normalized_guide_rate(rate(status.as_ref().and_then(|s| s.guide_rate_ra_sidereal))),
            normalized_guide_rate(rate(
                status.as_ref().and_then(|s| s.guide_rate_dec_sidereal),
            )),
        )
    }

    fn publish(&self) {
        let (connected, guiding) = {
            let s = self.state.lock();
            (s.connected, s.guiding)
        };
        let scale = self.pixel_scale();
        self.status.send_modify(|st| {
            st.connected = connected;
            st.state = match (connected, guiding) {
                (false, _) => GuiderState::Disconnected,
                (true, false) => GuiderState::Stopped,
                (true, true) => GuiderState::Guiding,
            };
            st.pixel_scale_arcsec = scale;
        });
    }

    fn set_state(&self, f: impl FnOnce(&mut State)) {
        let previous = self.status.borrow().state;
        f(&mut self.state.lock());
        self.publish();
        let state = self.status.borrow().state;
        if state != previous {
            let _ = self
                .notes
                .send(GuiderNotification::StateChanged { state, previous });
        }
    }

    /// C# `Disconnect`.
    fn disconnect(&self) {
        let watcher = self.state.lock().watcher.take();
        if let Some(w) = watcher {
            w.cancel();
        }
        self.set_state(|s| {
            s.connected = false;
            s.guiding = false;
        });
    }

    /// C# `SelectDitherPulse`.
    fn select_dither_pulse(&self, pixels: f64, ra_only: bool) -> Result<DitherPulses, GuiderError> {
        let scale = self.pixel_scale().ok_or_else(|| {
            GuiderError::InvalidState(
                "the image scale is unknown (main camera pixel size and focal length)".into(),
            )
        })?;
        let (we_rate, ns_rate) = self.guide_rates();
        let minimum = self.cfg.lock().minimum_dither_pixels;
        let effective = normalize_minimum(pixels, minimum);
        if (effective - minimum).abs() > f64::EPSILON && minimum != 0.0 {
            tracing::warn!(
                "Mount Dither minimum of {minimum} pixels is outside the valid range of 0 to {pixels} pixels and will use {effective} pixels"
            );
        }
        let (previous, target) = {
            let mut s = self.state.lock();
            let previous = s.previous;
            let target = s
                .selector
                .select_offset(previous, pixels, effective, ra_only);
            s.previous = target;
            (previous, target)
        };
        // pixels * (arcseconds per pixel) / (arcseconds per second) = seconds
        let we = (target.west_east_pixels - previous.west_east_pixels) * scale / we_rate;
        let ns = (target.north_south_pixels - previous.north_south_pixels) * scale / ns_rate;
        tracing::info!(
            "Dither target from ({}, {}) to ({}, {}) using guide durations of {we} and {ns} seconds",
            previous.west_east_pixels,
            previous.north_south_pixels,
            target.west_east_pixels,
            target.north_south_pixels
        );
        let _ = self.notes.send(GuiderNotification::Dithered {
            dx: target.west_east_pixels - previous.west_east_pixels,
            dy: target.north_south_pixels - previous.north_south_pixels,
        });
        Ok(DitherPulses {
            west_east: if we >= 0.0 {
                GuideDirection::East
            } else {
                GuideDirection::West
            },
            north_south: if ns >= 0.0 {
                GuideDirection::North
            } else {
                GuideDirection::South
            },
            west_east_duration: Duration::from_secs_f64(we.abs()),
            north_south_duration: Duration::from_secs_f64(ns.abs()),
        })
    }

    /// C# `Dither`: pulses, then the settle time, then while the mount still pulse-guides.
    async fn dither(
        &self,
        d: DitherSpec,
        ct: &CancellationToken,
    ) -> Result<SettleReport, GuiderError> {
        if !self.state.lock().connected {
            return Err(GuiderError::NotConnected);
        }
        // extra defence against a mount disconnected right before the dither
        let mount = self
            .mount()
            .filter(|m| m.is_connected())
            .ok_or_else(|| GuiderError::InvalidState("the mount is not connected".into()))?;
        let started = Instant::now();
        let pulses = self.select_dither_pulse(d.pixels, d.ra_only)?;
        let _ = self.notes.send(GuiderNotification::SettleBegin {
            time: Timestamp::now(),
        });
        self.status.send_modify(|s| s.settling = true);
        let result = self.run_dither(&mount, pulses, &d, ct).await;
        self.status.send_modify(|s| {
            s.settling = false;
            s.settle = None;
        });
        let report = SettleReport {
            success: result.is_ok(),
            error: result.as_ref().err().map(ToString::to_string),
            total_frames: 0,
            dropped_frames: 0,
            duration_s: started.elapsed().as_secs_f64(),
        };
        let _ = self
            .notes
            .send(GuiderNotification::SettleDone(report.clone()));
        result.map(|()| report)
    }

    async fn run_dither(
        &self,
        mount: &MountHandle,
        p: DitherPulses,
        d: &DitherSpec,
        ct: &CancellationToken,
    ) -> Result<(), GuiderError> {
        let pulse = |dir, dur: Duration| async move {
            if dur.is_zero() {
                return Ok(());
            }
            mount.pulse_guide(dir, dur, ct).await.map_err(|e| {
                if ct.is_cancelled() {
                    GuiderError::Cancelled
                } else {
                    GuiderError::Failed(format!("dither pulse failed: {e}"))
                }
            })
        };
        pulse(p.west_east, p.west_east_duration).await?;
        if !d.ra_only {
            pulse(p.north_south, p.north_south_duration).await?;
        }
        let settle = Duration::from_secs_f64(d.settle.time_s.max(0.0));
        tokio::select! {
            () = ct.cancelled() => return Err(GuiderError::Cancelled),
            () = tokio::time::sleep(settle) => {}
        }
        while mount
            .state()
            .status
            .as_ref()
            .is_some_and(|s| s.pulse_guiding)
        {
            tokio::select! {
                () = ct.cancelled() => return Err(GuiderError::Cancelled),
                () = tokio::time::sleep(PULSE_GUIDING_POLL) => {}
            }
        }
        Ok(())
    }
}

impl Guider for DirectGuider {
    fn source(&self) -> GuiderSource {
        GuiderSource::Direct
    }

    fn status(&self) -> watch::Receiver<GuiderStatus> {
        self.inner.status.subscribe()
    }

    fn notifications(&self) -> broadcast::Receiver<GuiderNotification> {
        self.inner.notes.subscribe()
    }

    /// C# `Connect`: connected while the mount is; the guider disconnects when the mount does
    /// (C# `UpdateDeviceInfo`).
    fn connect<'a>(&'a self, _ct: &'a CancellationToken) -> BoxFuture<'a, Result<(), GuiderError>> {
        Box::pin(async move {
            let Some(mount) = self.inner.mount().filter(|m| m.is_connected()) else {
                self.inner.disconnect();
                return Err(GuiderError::Failed(
                    "Mount Dither needs a connected mount.".into(),
                ));
            };
            let watcher = CancellationToken::new();
            let old = {
                let mut s = self.inner.state.lock();
                s.watcher.replace(watcher.clone())
            };
            if let Some(old) = old {
                old.cancel();
            }
            self.inner.set_state(|s| s.connected = true);
            let inner = Arc::downgrade(&self.inner);
            let mut rx = mount.watch();
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        () = watcher.cancelled() => return,
                        r = rx.changed() => if r.is_err() { break },
                    }
                    if !rx.borrow_and_update().connected {
                        break;
                    }
                }
                if let Some(inner) = inner.upgrade()
                    && !watcher.is_cancelled()
                {
                    tracing::warn!(
                        "Telescope is disconnected. Direct Guide will disconnect. Dither will not occur."
                    );
                    inner.disconnect();
                }
            });
            Ok(())
        })
    }

    fn disconnect(&self) -> BoxFuture<'_, Result<(), GuiderError>> {
        Box::pin(async move {
            self.inner.disconnect();
            Ok(())
        })
    }

    /// No guide camera: nothing to loop.
    fn start_looping(&self) -> BoxFuture<'_, Result<(), GuiderError>> {
        Box::pin(async {
            Err(GuiderError::Unsupported(
                "Mount Dither takes no guide frames".into(),
            ))
        })
    }

    fn stop_looping(&self) -> BoxFuture<'_, Result<(), GuiderError>> {
        self.stop_guiding()
    }

    /// C# `AutoSelectGuideStar`: nothing to select, always succeeds.
    fn auto_select_star(&self) -> BoxFuture<'_, Result<(), GuiderError>> {
        Box::pin(async { Ok(()) })
    }

    fn select_star(&self, _x: f64, _y: f64) -> BoxFuture<'_, Result<StarSelection, GuiderError>> {
        Box::pin(async {
            Err(GuiderError::Unsupported(
                "Mount Dither has no guide star".into(),
            ))
        })
    }

    /// C# `StartGuiding`: marks the guider as guiding, nothing to settle.
    fn start_guiding<'a>(
        &'a self,
        _force_calibration: bool,
        _settle: SettleSpec,
        _ct: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<SettleReport, GuiderError>> {
        Box::pin(async move {
            if !self.inner.state.lock().connected {
                return Err(GuiderError::NotConnected);
            }
            self.inner.set_state(|s| s.guiding = true);
            Ok(SettleReport {
                success: true,
                ..SettleReport::default()
            })
        })
    }

    /// C# `StopGuiding` (idempotent here; NINA answers false when it was not guiding).
    fn stop_guiding(&self) -> BoxFuture<'_, Result<(), GuiderError>> {
        Box::pin(async move {
            if !self.inner.state.lock().connected {
                return Err(GuiderError::NotConnected);
            }
            self.inner.set_state(|s| s.guiding = false);
            Ok(())
        })
    }

    /// C# `Pause`: pausing ends "guiding"; resuming marks it guiding again.
    fn set_paused(&self, paused: bool) -> BoxFuture<'_, Result<(), GuiderError>> {
        Box::pin(async move {
            if !self.inner.state.lock().connected {
                return Err(GuiderError::NotConnected);
            }
            self.inner.set_state(|s| s.guiding = !paused);
            Ok(())
        })
    }

    fn dither<'a>(
        &'a self,
        d: DitherSpec,
        ct: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<SettleReport, GuiderError>> {
        Box::pin(self.inner.dither(d, ct))
    }

    /// C# `ClearCalibration`: nothing to clear.
    fn clear_calibration(&self) -> BoxFuture<'_, Result<(), GuiderError>> {
        Box::pin(async { Ok(()) })
    }

    fn calibration(&self) -> Option<CalibrationInfo> {
        None
    }

    fn steps_after(&self, _seq: u64, _limit: usize) -> Vec<GuideStepRecord> {
        Vec::new()
    }

    fn rms_window(&self, _from: Timestamp, _to: Timestamp) -> Option<RmsMeta> {
        None
    }

    fn latest_frame(&self) -> Option<GuideFrameSnapshot> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> DirectGuiderConfig {
        DirectGuiderConfig {
            mount: None,
            pixel_size_um: 3.76,
            focal_length_mm: 800.0,
            minimum_dither_pixels: 0.0,
        }
    }

    #[test]
    fn scale_and_rates_follow_nina() {
        assert!((arcsec_per_pixel(3.76, 800.0) - 0.969_444_6).abs() < 1e-6);
        assert!((normalized_guide_rate(None) - 7.5205).abs() < 1e-12);
        assert!((normalized_guide_rate(Some(f64::NAN)) - 7.5205).abs() < 1e-12);
        assert!((normalized_guide_rate(Some(3.0)) - 3.0).abs() < 1e-12);
    }

    #[test]
    fn pulses_move_from_the_previous_target() {
        let seq = [DitherOffset::new(3.0, -2.0), DitherOffset::new(1.0, 1.0)];
        let mut i = 0;
        let g = DirectGuider::with_selector(
            cfg(),
            DitherOffsetSelector::with_factory(Box::new(move |_| {
                let o = seq[i % 2];
                i += 1;
                o
            })),
        );
        let scale = g.pixel_scale().unwrap();
        let rate = SIDEREAL_RATE_ARCSEC_PER_SEC / 2.0;
        let p = g.inner.select_dither_pulse(5.0, false).unwrap();
        assert_eq!(p.west_east, GuideDirection::East);
        assert_eq!(p.north_south, GuideDirection::South);
        assert!((p.west_east_duration.as_secs_f64() - 3.0 * scale / rate).abs() < 1e-6);
        assert!((p.north_south_duration.as_secs_f64() - 2.0 * scale / rate).abs() < 1e-6);
        let p = g.inner.select_dither_pulse(5.0, false).unwrap();
        assert_eq!(p.west_east, GuideDirection::West);
        assert_eq!(p.north_south, GuideDirection::North);
        assert!((p.west_east_duration.as_secs_f64() - 2.0 * scale / rate).abs() < 1e-6);
        assert!((p.north_south_duration.as_secs_f64() - 3.0 * scale / rate).abs() < 1e-6);
    }

    #[tokio::test]
    async fn needs_a_mount() {
        let g = DirectGuider::new(cfg());
        let ct = CancellationToken::new();
        assert!(g.connect(&ct).await.is_err());
        assert_eq!(g.status().borrow().state, GuiderState::Disconnected);
        assert_eq!(
            g.dither(
                DitherSpec {
                    pixels: 3.0,
                    ra_only: false,
                    settle: SettleSpec::default()
                },
                &ct
            )
            .await,
            Err(GuiderError::NotConnected)
        );
        assert!(g.auto_select_star().await.is_ok());
        assert!(matches!(
            g.start_looping().await,
            Err(GuiderError::Unsupported(_))
        ));
        assert!(g.direct_guide_duration_s(5.0).is_some());
    }
}
