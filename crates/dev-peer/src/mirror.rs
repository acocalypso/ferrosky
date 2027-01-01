// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The follower's copy of the leader's mount and guider state.

use ferrosky_coord::link::PeerLinkHandle;
use ferrosky_core::coords::{Epoch, Equatorial, PierSide, Site};
use ferrosky_core::meta::RmsMeta;
use ferrosky_core::units::Angle;
use ferrosky_equipment::{
    AlignmentMode, AxisRate, EquatorialSystem, MountCaps, MountStatus, TrackingMode, TrackingOffset,
};
use ferrosky_guiding::{
    GuiderNotification, GuiderSource, GuiderState, GuiderStatus, SettleProgress,
};
use ferrosky_proto::mount::{
    AlignmentModeDto, MountCapabilitiesDto, MountStatusDto, PierSideDto, TrackingModeDto,
};
use ferrosky_proto::{
    Coordinates, DeviceStateEvent, EpochDto, EventFrame, GuiderStateDto, GuiderStateKind,
    MountStateDto,
};
use parking_lot::Mutex;
use std::sync::{Arc, OnceLock};
use tokio::sync::{broadcast, watch};

/// Capacity of the mirrored guider notification channel.
const NOTIFICATION_CAPACITY: usize = 64;

/// What the follower knows of the leader's mount.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MountMirror {
    /// The leader's mount is connected.
    pub connected: bool,
    /// Capabilities of the leader's mount, read once from `GET devices/mount`.
    pub caps: Option<MountCaps>,
    /// The leader's last `device.state:mount` status.
    pub status: Option<MountStatus>,
}

/// Mirror of the leader's mount and guider, shared by [`PeerMount`](crate::PeerMount),
/// [`PeerGuider`](crate::PeerGuider) and the coordination service that feeds it.
pub struct PeerMirror {
    leader: Mutex<String>,
    link: OnceLock<PeerLinkHandle>,
    link_up: watch::Sender<bool>,
    mount: watch::Sender<MountMirror>,
    guider: watch::Sender<GuiderStatus>,
    notifications: broadcast::Sender<GuiderNotification>,
}

impl std::fmt::Debug for PeerMirror {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PeerMirror")
            .field("leader", &*self.leader.lock())
            .field("link_up", &*self.link_up.borrow())
            .finish_non_exhaustive()
    }
}

impl PeerMirror {
    /// An empty mirror whose link is down. `leader` is the name shown in messages.
    #[must_use]
    pub fn new(leader: impl Into<String>) -> Arc<Self> {
        Arc::new(Self {
            leader: Mutex::new(leader.into()),
            link: OnceLock::new(),
            link_up: watch::channel(false).0,
            mount: watch::channel(MountMirror::default()).0,
            guider: watch::channel(GuiderStatus {
                source: GuiderSource::Peer,
                ..GuiderStatus::default()
            })
            .0,
            notifications: broadcast::channel(NOTIFICATION_CAPACITY).0,
        })
    }

    /// Name of the leader (its instance name once known, else the configured label).
    #[must_use]
    pub fn leader(&self) -> String {
        self.leader.lock().clone()
    }

    /// Set the name of the leader.
    pub fn set_leader(&self, name: impl Into<String>) {
        *self.leader.lock() = name.into();
    }

    /// Give the mirror the link it reads capabilities and snapshots through. Only the first
    /// call has an effect.
    pub fn attach_link(&self, link: PeerLinkHandle) {
        let _ = self.link.set(link);
    }

    /// The attached link, if any.
    #[must_use]
    pub fn link(&self) -> Option<&PeerLinkHandle> {
        self.link.get()
    }

    /// The link to the leader came up or was lost. While it is down the mirrored mount reports
    /// no coordinates and the stale flag.
    pub fn set_link_up(&self, up: bool) {
        self.link_up.send_replace(up);
        // Wake the mount watchers so a stale status is re-read.
        self.mount.send_modify(|_| {});
    }

    /// Whether the link is up (`false` means the mirrored state is stale).
    #[must_use]
    pub fn link_is_up(&self) -> bool {
        *self.link_up.borrow()
    }

    /// The mirrored mount.
    #[must_use]
    pub fn mount(&self) -> watch::Receiver<MountMirror> {
        self.mount.subscribe()
    }

    /// Latest mirrored mount.
    #[must_use]
    pub fn mount_snapshot(&self) -> MountMirror {
        self.mount.borrow().clone()
    }

    /// The mirrored guider status (source `peer`).
    #[must_use]
    pub fn guider_status(&self) -> watch::Receiver<GuiderStatus> {
        self.guider.subscribe()
    }

    /// Mirrored guider events.
    #[must_use]
    pub fn guider_notifications(&self) -> broadcast::Receiver<GuiderNotification> {
        self.notifications.subscribe()
    }

    /// Apply a frame the link forwarded: `device.state` of the mount and `guider.state`. Other
    /// frames are ignored.
    pub fn apply_remote(&self, frame: &EventFrame) {
        match frame.topic.as_str() {
            "device.state" => {
                if let Ok(event) = serde_json::from_value::<DeviceStateEvent>(frame.data.clone())
                    && frame.data.get("kind").and_then(serde_json::Value::as_str) == Some("mount")
                {
                    let status = event
                        .status
                        .and_then(|json| serde_json::from_value::<MountStatusDto>(json.0).ok())
                        .map(|dto| mount_status(&dto));
                    self.mount.send_modify(|mirror| {
                        mirror.connected = event.connected;
                        mirror.status = if event.connected { status } else { None };
                    });
                }
            }
            "guider.state" => {
                if let Ok(dto) = serde_json::from_value::<GuiderStateDto>(frame.data.clone()) {
                    self.apply_guider_state(&dto);
                }
            }
            _ => {}
        }
    }

    /// Apply a `GET devices/mount` read.
    pub fn apply_mount_state(&self, state: &MountStateDto) {
        self.mount.send_modify(|mirror| {
            mirror.connected = state.connected;
            mirror.caps = state.capabilities.as_ref().map(mount_caps);
            mirror.status = state
                .status
                .as_ref()
                .filter(|_| state.connected)
                .map(mount_status);
        });
    }

    /// Apply a `GET guider` read or a `guider.state` event.
    pub fn apply_guider_state(&self, dto: &GuiderStateDto) {
        let status = guider_status(dto);
        let previous = self.guider.borrow().state;
        self.guider.send_replace(status.clone());
        if previous != status.state {
            // No subscriber is fine.
            let _ = self.notifications.send(GuiderNotification::StateChanged {
                state: status.state,
                previous,
            });
        }
    }

    /// Read the leader's mount and guider through the link (after it came up).
    pub async fn refresh(&self) {
        let Some(link) = self.link.get() else {
            return;
        };
        let client = link.client();
        match client.mount_state().await {
            Ok(state) => self.apply_mount_state(&state),
            Err(error) => tracing::debug!(%error, "could not read the leader's mount"),
        }
        match client.guider_state().await {
            Ok(state) => self.apply_guider_state(&state),
            Err(error) => tracing::debug!(%error, "could not read the leader's guider"),
        }
    }
}

fn equatorial(value: &Coordinates) -> Equatorial {
    Equatorial {
        ra: Angle::from_deg(value.ra_deg),
        dec: Angle::from_deg(value.dec_deg),
        epoch: match value.epoch {
            EpochDto::J2000 => Epoch::J2000,
            EpochDto::Jnow => Epoch::JNow,
        },
    }
}

fn tracking_mode(value: TrackingModeDto) -> TrackingMode {
    match value {
        TrackingModeDto::Sidereal => TrackingMode::Sidereal,
        TrackingModeDto::Lunar => TrackingMode::Lunar,
        TrackingModeDto::Solar => TrackingMode::Solar,
        TrackingModeDto::King => TrackingMode::King,
        TrackingModeDto::Stopped => TrackingMode::Stopped,
    }
}

/// The leader's mount status as the follower's domain status.
pub(crate) fn mount_status(dto: &MountStatusDto) -> MountStatus {
    let coordinates = equatorial(&dto.coordinates);
    let status = MountStatus {
        pointing_known: dto.pointing_known,
        coordinates,
        coordinates_j2000: dto
            .coordinates_j2000
            .as_ref()
            .map_or(coordinates, equatorial),
        alt: Angle::from_deg(dto.alt_deg.unwrap_or(0.0)),
        az: Angle::from_deg(dto.az_deg.unwrap_or(0.0)),
        sidereal_time: Angle::from_deg(dto.sidereal_time_deg.unwrap_or(0.0)),
        hour_angle: Angle::from_deg(dto.hour_angle_deg.unwrap_or(0.0)),
        pier_side: match dto.pier_side {
            PierSideDto::East => PierSide::East,
            PierSideDto::West => PierSide::West,
            PierSideDto::Unknown => PierSide::Unknown,
        },
        slewing: dto.slewing,
        tracking: dto.tracking,
        tracking_mode: tracking_mode(dto.tracking_mode),
        tracking_offset: dto
            .tracking_offset
            .and_then(|o| TrackingOffset::new(o.ra_arcsec_per_s, o.dec_arcsec_per_s)),
        at_park: dto.at_park,
        at_home: dto.at_home,
        pulse_guiding: dto.pulse_guiding,
        time_to_meridian_s: dto.time_to_meridian_s,
        time_to_flip_s: dto.time_to_flip_s,
        site: dto.site.as_ref().map(|site| Site {
            latitude: Angle::from_deg(site.latitude_deg),
            longitude: Angle::from_deg(site.longitude_deg),
            elevation_m: site.elevation_m,
        }),
        utc: dto.utc.map(|utc| utc.0),
        clock_offset_s: dto.clock_offset_s,
        guide_rate_ra_sidereal: dto.guide_rate_ra_x_sidereal,
        guide_rate_dec_sidereal: dto.guide_rate_dec_x_sidereal,
    };
    if status.pointing_known {
        status
    } else {
        status.without_pointing()
    }
}

/// The leader's mount capabilities as the capabilities of the read-only mirror: every action
/// is off, the geometry and rates are kept.
pub(crate) fn mount_caps(dto: &MountCapabilitiesDto) -> MountCaps {
    MountCaps {
        can_slew: false,
        can_slew_alt_az: false,
        can_sync: false,
        can_park: false,
        can_unpark: false,
        can_set_park: false,
        can_find_home: false,
        can_pulse_guide: false,
        can_set_pier_side: false,
        can_set_tracking: false,
        can_set_tracking_offset: false,
        can_move_primary_axis: false,
        can_move_secondary_axis: false,
        axis_rates: dto
            .axis_rates_deg_s
            .iter()
            .map(|rate| AxisRate {
                min_deg_s: rate.min_deg_s,
                max_deg_s: rate.max_deg_s,
            })
            .collect(),
        tracking_modes: dto
            .tracking_modes
            .iter()
            .copied()
            .map(tracking_mode)
            .collect(),
        alignment_mode: match dto.alignment_mode {
            AlignmentModeDto::AltAz => AlignmentMode::AltAz,
            AlignmentModeDto::Polar => AlignmentMode::Polar,
            AlignmentModeDto::GermanPolar => AlignmentMode::GermanPolar,
        },
        equatorial_system: match dto.equatorial_system {
            EpochDto::J2000 => EquatorialSystem::J2000,
            EpochDto::Jnow => EquatorialSystem::JNow,
        },
    }
}

/// Capabilities before the leader's are known: the mirror can do nothing.
pub(crate) fn blank_caps() -> MountCaps {
    MountCaps {
        can_slew: false,
        can_sync: false,
        can_set_tracking: false,
        tracking_modes: Vec::new(),
        ..MountCaps::default()
    }
}

/// Status of a mirror that has nothing to show (link lost, leader mount not connected).
pub(crate) fn blank_status() -> MountStatus {
    let origin = Equatorial {
        ra: Angle::from_deg(0.0),
        dec: Angle::from_deg(0.0),
        epoch: Epoch::J2000,
    };
    MountStatus {
        pointing_known: false,
        coordinates: origin,
        coordinates_j2000: origin,
        alt: Angle::from_deg(0.0),
        az: Angle::from_deg(0.0),
        sidereal_time: Angle::from_deg(0.0),
        hour_angle: Angle::from_deg(0.0),
        pier_side: PierSide::Unknown,
        slewing: false,
        tracking: false,
        tracking_mode: TrackingMode::Stopped,
        tracking_offset: None,
        at_park: false,
        at_home: false,
        pulse_guiding: false,
        time_to_meridian_s: None,
        time_to_flip_s: None,
        site: None,
        utc: None,
        clock_offset_s: None,
        guide_rate_ra_sidereal: None,
        guide_rate_dec_sidereal: None,
    }
}

fn guider_state(kind: GuiderStateKind) -> GuiderState {
    match kind {
        GuiderStateKind::Disconnected => GuiderState::Disconnected,
        // A newer peer: its guider is there, but nothing may count on it.
        GuiderStateKind::Connecting | GuiderStateKind::Unknown => GuiderState::Connecting,
        GuiderStateKind::Stopped => GuiderState::Stopped,
        GuiderStateKind::Looping => GuiderState::Looping,
        GuiderStateKind::Selected => GuiderState::Selected,
        GuiderStateKind::Calibrating => GuiderState::Calibrating,
        GuiderStateKind::Guiding => GuiderState::Guiding,
        GuiderStateKind::LostLock => GuiderState::LostLock,
        GuiderStateKind::Reacquiring => GuiderState::Reacquiring,
        GuiderStateKind::Paused => GuiderState::Paused,
        GuiderStateKind::Failed => GuiderState::Failed,
    }
}

/// The leader's guider state as the status of the mirror (source `peer`).
pub(crate) fn guider_status(dto: &GuiderStateDto) -> GuiderStatus {
    GuiderStatus {
        state: guider_state(dto.state),
        connected: dto.connected,
        source: GuiderSource::Peer,
        camera_name: dto.camera_name.clone(),
        exposure_s: dto.exposure_s,
        pixel_scale_arcsec: dto.pixel_scale_arcsec,
        frame_number: dto.frame_number,
        rms: dto.rms.as_ref().map(|rms| RmsMeta {
            ra_px: rms.ra_px,
            dec_px: rms.dec_px,
            total_px: rms.total_px,
            ra_arcsec: rms.ra_arcsec,
            dec_arcsec: rms.dec_arcsec,
            total_arcsec: rms.total_arcsec,
            peak_ra: rms.peak_ra_px,
            peak_dec: rms.peak_dec_px,
        }),
        rms_samples: dto.rms.as_ref().map_or(0, |rms| rms.samples),
        settling: dto.settling,
        settle: dto.settle.as_ref().map(|settle| SettleProgress {
            distance_px: settle.distance_px,
            time_s: settle.time_s,
            settle_time_s: settle.settle_time_s,
            star_locked: settle.star_locked,
        }),
        stars_used: dto.stars_used,
        calibrated: dto.calibrated,
        last_error: dto.last_error.clone(),
        ..GuiderStatus::default()
    }
}
