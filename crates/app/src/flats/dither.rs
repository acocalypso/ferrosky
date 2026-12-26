// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Sequencer/SequenceItem/FlatDevice/SkyFlat.cs

//! Small mount moves between sky flats, so that a stack of them averages the stars away.

use ferrosky_core::CancellationToken;
use ferrosky_equipment::MountHandle;
use ferrosky_guiding::{
    DitherSpec, Guider, SettleSpec,
    direct::{DirectGuider, DirectGuiderConfig},
};

use crate::CoreHandle;

/// The direct guider of one sky flat entry. It keeps the moves close to the first position.
pub(super) struct SkyDither {
    guider: DirectGuider,
    pixels: f64,
    ra_only: bool,
}

/// The mount when it tracks and takes pulses from this daemon.
fn tracking_mount(core: &CoreHandle) -> Option<MountHandle> {
    core.equipment().mount().filter(|mount| {
        let state = mount.state();
        mount.is_connected()
            && !mount.descriptor().read_only
            && state
                .capabilities
                .is_some_and(|capabilities| capabilities.can_pulse_guide)
            && state
                .status
                .is_some_and(|status| status.tracking && !status.at_park && !status.slewing)
    })
}

impl SkyDither {
    /// `None` when this rig cannot dither or the profile has no dither size.
    pub(super) async fn new(core: &CoreHandle, cancel: &CancellationToken) -> Option<Self> {
        let mount = tracking_mount(core)?;
        let settings = &core.profiles().active().settings;
        let dither = &settings.guiding.dither;
        let guider = DirectGuider::new(DirectGuiderConfig {
            mount: Some(mount),
            pixel_size_um: core
                .equipment()
                .camera()
                .and_then(|camera| camera.state().capabilities)
                .map_or(0.0, |capabilities| capabilities.pixel_size_um),
            focal_length_mm: settings.telescope.focal_length_mm,
            minimum_dither_pixels: 0.0,
        });
        if dither.pixels <= 0.0 || guider.pixel_scale().is_none() {
            return None;
        }
        guider.connect(cancel).await.ok()?;
        Some(Self {
            guider,
            pixels: dither.pixels,
            ra_only: dither.ra_only,
        })
    }

    /// End the watch on the mount.
    pub(super) async fn close(self) {
        // Its only error is that it was not connected.
        let _ = self.guider.disconnect().await;
    }

    /// Move to the next position. A mount that stopped tracking stays where it is.
    pub(super) async fn next(
        &self,
        core: &CoreHandle,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        if tracking_mount(core).is_none() {
            return Ok(());
        }
        let spec = DitherSpec {
            pixels: self.pixels,
            ra_only: self.ra_only,
            // Nothing has to settle: the pulses are over and a flat needs no round stars.
            settle: SettleSpec {
                time_s: 0.0,
                ..SettleSpec::default()
            },
        };
        self.guider
            .dither(spec, cancel)
            .await
            .map(|_| ())
            .map_err(|error| error.to_string())
    }
}
