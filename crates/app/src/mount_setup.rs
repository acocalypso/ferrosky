// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Time and site of the mount. Without them a mount cannot turn sky coordinates into axis
//! angles; many forget both when switched off.

use crate::CoreHandle;
use crate::core::distance_km;
use ferrosky_core::coords::Site;
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::units::Angle;
use ferrosky_equipment::{MountHandle, MountStatus};
use ferrosky_profile::settings::{MountSiteSync, MountTimeSync, SiteSettings};
use ferrosky_proto::{MountTimeAndSiteRequest, MountTimeAndSiteResult, MountWriteResult};

impl CoreHandle {
    /// Send the daemon clock and the profile's site to the mount.
    ///
    /// # Errors
    /// Every device error except "not supported", which is reported per value.
    pub async fn send_mount_time_and_site(
        &self,
        mount: &MountHandle,
        request: &MountTimeAndSiteRequest,
    ) -> DeviceResult<MountTimeAndSiteResult> {
        // The site first: a mount may derive its local time from the longitude.
        let site = if request.site {
            let active = self.profiles().active();
            outcome(mount.set_site(site(&active.settings.site)).await)?
        } else {
            MountWriteResult::Skipped
        };
        let time = if request.time {
            outcome(mount.set_clock().await)?
        } else {
            MountWriteResult::Skipped
        };
        Ok(MountTimeAndSiteResult { time, site })
    }

    /// Give a freshly connected mount what the profile asks for. A failure is logged and does not
    /// undo the connection.
    pub async fn prepare_mount(&self) {
        let Some(mount) = self.equipment().mount() else {
            return;
        };
        let state = mount.state();
        let Some(status) = state.status.filter(|_| state.connected) else {
            return;
        };
        if mount.descriptor().read_only {
            return;
        }
        let active = self.profiles().active();
        let telescope = &active.settings.telescope;
        let own = &active.settings.site;
        if telescope.mount_site_sync == MountSiteSync::FromMount && status.site.is_some() {
            // A far move is refused; the clients then show the difference and ask.
            if let Err(error) = self.take_mount_site() {
                tracing::warn!(%error, "the profile keeps its site");
            }
        }
        let request = MountTimeAndSiteRequest {
            time: match telescope.mount_time_sync {
                MountTimeSync::WhenMissing => status.utc.is_none(),
                MountTimeSync::Always => true,
                MountTimeSync::Never => false,
            },
            site: send_site(telescope.mount_site_sync, own, status.site.as_ref()),
        };
        self.send_logged(&mount, &request).await;
    }

    /// Hand a site that was just set in the daemon on to the mount.
    pub async fn pass_on_site(&self) {
        let active = self.profiles().active();
        let sync = active.settings.telescope.mount_site_sync;
        self.pass_on(false, |status| {
            send_site(sync, &active.settings.site, status.site.as_ref())
        })
        .await;
    }

    /// Hand a clock that was just set in the daemon on to the mount. It goes out even when the
    /// mount already has a time: that may be the wrong one this daemon sent earlier.
    pub(crate) async fn pass_on_time(&self) {
        let sync = self.profiles().active().settings.telescope.mount_time_sync;
        self.pass_on(sync != MountTimeSync::Never, |_| false).await;
    }

    async fn pass_on(&self, time: bool, site: impl FnOnce(&MountStatus) -> bool) {
        let Some(mount) = self.equipment().mount() else {
            return;
        };
        let state = mount.state();
        let Some(status) = state.status.filter(|_| state.connected) else {
            return;
        };
        if mount.descriptor().read_only {
            return;
        }
        let request = MountTimeAndSiteRequest {
            time,
            site: site(&status),
        };
        self.send_logged(&mount, &request).await;
    }

    async fn send_logged(&self, mount: &MountHandle, request: &MountTimeAndSiteRequest) {
        if !request.time && !request.site {
            return;
        }
        match self.send_mount_time_and_site(mount, request).await {
            Ok(result) => {
                tracing::info!(time = ?result.time, site = ?result.site, "mount time and site");
            }
            Err(error) => {
                tracing::warn!(%error, "the mount did not take the time and site");
            }
        }
    }

    /// Position of the connected mount in degrees and metres, when it knows its site.
    pub(crate) fn mount_position(&self) -> Option<(f64, f64, f64)> {
        let state = self.equipment().mount()?.state();
        let site = state.status.filter(|_| state.connected)?.site?;
        Some((site.latitude.deg(), site.longitude.deg(), site.elevation_m))
    }

    /// Mount clock minus daemon clock, when the connected mount has a clock.
    pub(crate) fn mount_clock_offset(&self) -> Option<jiff::SignedDuration> {
        let state = self.equipment().mount()?.state();
        let offset = state.status.filter(|_| state.connected)?.clock_offset_s?;
        jiff::SignedDuration::try_from_secs_f64(offset).ok()
    }
}

fn send_site(sync: MountSiteSync, own: &SiteSettings, mount: Option<&Site>) -> bool {
    // Nobody has entered a site yet: the example site would mislead the mount.
    let example = SiteSettings::default();
    let entered =
        (own.latitude_deg, own.longitude_deg) != (example.latitude_deg, example.longitude_deg);
    entered
        && match sync {
            MountSiteSync::Ask => mount.is_none(),
            MountSiteSync::ToMount => mount.is_none_or(|site| differs(own, site)),
            // The mount is the source; it has nothing to give when its site is unset.
            MountSiteSync::FromMount | MountSiteSync::Never => false,
        }
}

/// Small mounts store arc minutes only, so an exact comparison would write at every connection.
fn differs(own: &SiteSettings, site: &Site) -> bool {
    distance_km(
        own.latitude_deg,
        own.longitude_deg,
        site.latitude.deg(),
        site.longitude.deg(),
    ) > 0.1
        || (own.elevation_m - site.elevation_m).abs() > 10.0
}

fn site(settings: &SiteSettings) -> Site {
    Site {
        latitude: Angle::from_deg(settings.latitude_deg),
        longitude: Angle::from_deg(settings.longitude_deg),
        elevation_m: settings.elevation_m,
    }
}

fn outcome(result: DeviceResult<()>) -> Result<MountWriteResult, DeviceError> {
    match result {
        Ok(()) => Ok(MountWriteResult::Set),
        Err(error) if error.kind == ErrorKind::NotSupported => Ok(MountWriteResult::Unsupported),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_site_goes_the_chosen_way_and_the_example_site_never_does() {
        let own = SiteSettings {
            latitude_deg: -30.0,
            ..SiteSettings::default()
        };
        let same = site(&own);
        let other = Site {
            latitude: Angle::from_deg(-31.0),
            ..same
        };
        assert!(send_site(MountSiteSync::Ask, &own, None));
        assert!(!send_site(MountSiteSync::Ask, &own, Some(&other)));
        assert!(send_site(MountSiteSync::ToMount, &own, Some(&other)));
        assert!(!send_site(MountSiteSync::ToMount, &own, Some(&same)));
        assert!(!send_site(MountSiteSync::FromMount, &own, None));
        assert!(!send_site(MountSiteSync::Never, &own, None));
        let example = SiteSettings::default();
        assert!(!send_site(MountSiteSync::ToMount, &example, None));
    }
}
