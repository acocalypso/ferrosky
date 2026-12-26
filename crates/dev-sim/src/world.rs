// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! State shared between the simulated devices: where the mount points, where the focuser
//! is and which filter is in the beam decide what the cameras see.

use std::sync::atomic::{AtomicU64, Ordering};

use parking_lot::Mutex;

use crate::config::SimConfig;
use crate::filterwheel::FilterModel;
use crate::focuser::FocuserModel;
use crate::mount::MountModel;

/// The simulated observatory.
pub struct SimWorld {
    /// Configuration.
    pub cfg: SimConfig,
    /// Mount model.
    pub mount: Mutex<MountModel>,
    /// Focuser model.
    pub focuser: Mutex<FocuserModel>,
    /// Filter wheel model.
    pub filter: Mutex<FilterModel>,
    frames: AtomicU64,
    started: std::time::Instant,
}

impl SimWorld {
    /// Build the world from a configuration.
    #[must_use]
    pub fn new(cfg: SimConfig) -> Self {
        Self {
            mount: Mutex::new(MountModel::new(&cfg)),
            focuser: Mutex::new(FocuserModel::new(&cfg)),
            filter: Mutex::new(FilterModel::new(&cfg)),
            frames: AtomicU64::new(0),
            started: std::time::Instant::now(),
            cfg,
        }
    }

    /// Sky model at this moment: the configured background scaled by the twilight change.
    #[must_use]
    pub fn sky_now(&self) -> crate::config::SkyCfg {
        let mut sky = self.cfg.sky.clone();
        if sky.sky_change_per_s != 0.0 {
            let elapsed = self.started.elapsed().as_secs_f64();
            sky.sky_e_per_arcsec2_s *= (sky.sky_change_per_s * elapsed).exp();
        }
        sky
    }

    /// A fresh number for seeding frame noise.
    pub fn next_frame_id(&self) -> u64 {
        self.frames.fetch_add(1, Ordering::Relaxed)
    }
}
