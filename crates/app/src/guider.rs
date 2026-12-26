// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Guider slot, application-level controls, and guider events.

mod advanced;
mod guide_logs;
mod mgen;
mod monitor;
mod phd2;

pub(crate) use advanced::free_bytes;

use std::any::Any;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use ferrosky_core::CancellationToken;
use ferrosky_core::bus::Emitter;
use ferrosky_core::meta::RmsMeta;
use ferrosky_dev_mgen::MgenGuider;
use ferrosky_equipment::{CameraHandle, DeviceManager, MountHandle};
use ferrosky_guiding::direct::{DirectGuider, DirectGuiderConfig};
use ferrosky_guiding::internal::dark_library_files::{DarkLibraryFiles, DarkLoad};
use ferrosky_guiding::internal::guide_log_files::{GuideLogFiles, guide_log_night};
use ferrosky_guiding::internal::internal_guider::{InternalGuider, InternalGuiderConfig};
use ferrosky_guiding::internal::options;
use ferrosky_guiding::phd2::{Phd2Guider, Phd2GuiderConfig};
use ferrosky_guiding::sim::{SimGuider, SimGuiderConfig};
use ferrosky_guiding::{
    CalibrationInfo, DitherSpec, GuideFrameSnapshot, GuideStepRecord, Guider, GuiderAlert,
    GuiderError, GuiderNotification, GuiderSettingDescriptor, GuiderSource, GuiderState,
    GuiderStatus, LockPosition, SettleReport, SettleSpec, StarInfo, StarLostInfo, StarSelection,
};
use ferrosky_profile::{GuidingSource, Profile, ProfileStore};
use ferrosky_proto::{
    DarkLibraryDto, DarkLibraryRequest, GuideLogDto, GuideLogFileDto, GuideLogSamplesDto,
    GuideLogSamplesQuery,
};
use futures::future::BoxFuture;
use jiff::Timestamp;
use parking_lot::Mutex;
use uuid::Uuid;

pub use self::advanced::{
    AdvancedGuiderError, coach_hint_dto, coach_status_dto, incident_event_dto, note_dto,
};
pub use self::guide_logs::GuideLogError;
use self::monitor::Monitor;

type CameraLease = Box<dyn Any + Send + Sync>;

/// Guider events published by the application.
#[derive(Clone, Debug)]
pub enum GuiderEvent {
    /// A backend notification. Guide steps carry the application sequence number.
    Notification(GuiderNotification),
    /// A guide frame was registered as an image resource.
    Frame {
        /// Image resource ID.
        image_id: Uuid,
        /// Backend frame number.
        frame: u64,
        /// Exposure start.
        time: Timestamp,
    },
}

/// Dependencies of the guider slot.
pub struct GuiderServiceDeps {
    /// Profile selection and persisted guider settings.
    pub profiles: Arc<ProfileStore>,
    /// Live equipment handles for the native and direct sources.
    pub equipment: Arc<DeviceManager>,
    /// Directory for calibrations, guide logs, and dark libraries.
    pub guider_dir: PathBuf,
    /// The daemon's log folder (`ferroskyd.<date>.log`), excerpted into incident archives.
    pub log_dir: Option<PathBuf>,
    /// Application event emitter.
    pub events: Emitter<GuiderEvent>,
    /// Registers the latest image and returns its resource ID.
    pub register_frame: Arc<dyn Fn(GuideFrameSnapshot) -> Uuid + Send + Sync>,
    /// Releases the image resource on disconnect.
    pub clear_frame: Arc<dyn Fn() + Send + Sync>,
    /// Claims the camera shared with imaging for the lifetime of a native guider connection.
    pub acquire_camera: Arc<
        dyn Fn(CancellationToken) -> BoxFuture<'static, Result<CameraLease, GuiderError>>
            + Send
            + Sync,
    >,
    /// Mirror of the leader's guider on a follower (the `peer` source); `None` elsewhere.
    pub peer: Option<Arc<ferrosky_dev_peer::PeerMirror>>,
    /// Lacerta's `MG3lib`, for the MGEN-3 (`sdk.mgen3`).
    pub mgen3_library: Option<PathBuf>,
}

/// Dither request with the profile's defaults not yet applied.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DitherOverrides {
    /// Maximum dither, guide pixels.
    pub pixels: Option<f64>,
    /// RA only.
    pub ra_only: Option<bool>,
    /// Settle criteria.
    pub settle: Option<SettleSpec>,
}

/// Equipment handles a native guider took when it connected.
struct BoundDevices {
    mount: Option<MountHandle>,
    guide_camera: Option<CameraHandle>,
}

impl BoundDevices {
    fn current(equipment: &DeviceManager) -> Self {
        Self {
            mount: equipment.mount(),
            guide_camera: equipment.guide_camera(),
        }
    }

    /// Whether a device was connected again, or for the first time, since the guider took
    /// its handles.
    fn outdated(&self, source: GuiderSource, equipment: &DeviceManager) -> bool {
        let uses_camera = match source {
            GuiderSource::Internal => true,
            GuiderSource::Direct | GuiderSource::Simulator => false,
            GuiderSource::Phd2 | GuiderSource::Peer | GuiderSource::Mgen2 | GuiderSource::Mgen3 => {
                return false;
            }
        };
        let now = Self::current(equipment);
        let gone = |alive: Option<bool>| alive != Some(true);
        (now.mount.is_some() && gone(self.mount.as_ref().map(|mount| mount.is_alive())))
            || (uses_camera
                && now.guide_camera.is_some()
                && gone(self.guide_camera.as_ref().map(|camera| camera.is_alive())))
    }
}

#[derive(Clone)]
enum Backend {
    Internal(Arc<InternalGuider>),
    Phd2(Arc<Phd2Guider>),
    Direct(Arc<DirectGuider>),
    Peer(Arc<ferrosky_dev_peer::PeerGuider>),
    Mgen(Arc<MgenGuider>),
}

impl Backend {
    fn guider(&self) -> Arc<dyn Guider> {
        match self {
            Self::Internal(guider) => guider.clone(),
            Self::Phd2(guider) => guider.clone(),
            Self::Direct(guider) => guider.clone(),
            Self::Peer(guider) => guider.clone(),
            Self::Mgen(guider) => guider.clone(),
        }
    }
}

struct Session {
    backend: Backend,
    devices: BoundDevices,
    profile_id: Uuid,
    cancel: CancellationToken,
    pump: tokio::task::JoinHandle<()>,
}

struct PendingConnection<'a> {
    state: &'a ServiceState,
    deps: &'a GuiderServiceDeps,
    connected: bool,
}

impl<'a> PendingConnection<'a> {
    fn start(state: &'a ServiceState, deps: &'a GuiderServiceDeps, source: GuiderSource) -> Self {
        *state.pending.lock() = Some(source);
        deps.events.emit(GuiderEvent::Notification(
            GuiderNotification::StateChanged {
                state: GuiderState::Connecting,
                previous: GuiderState::Disconnected,
            },
        ));
        Self {
            state,
            deps,
            connected: false,
        }
    }
}

impl Drop for PendingConnection<'_> {
    fn drop(&mut self) {
        self.state.pending.lock().take();
        if !self.connected {
            self.deps.events.emit(GuiderEvent::Notification(
                GuiderNotification::StateChanged {
                    state: GuiderState::Disconnected,
                    previous: GuiderState::Connecting,
                },
            ));
        }
    }
}

#[derive(Default)]
struct ServiceState {
    transition: tokio::sync::Mutex<()>,
    active: Mutex<Option<Session>>,
    pending: Mutex<Option<GuiderSource>>,
    monitor: Mutex<Monitor>,
    detached_phd2: Mutex<Option<Arc<Phd2Guider>>>,
    settle: tokio::sync::Mutex<()>,
    dark_build: tokio::sync::Mutex<()>,
    guide_log_cache: Mutex<guide_logs::Cache>,
    /// Where the mount stood when the MGEN calibrated and chose its star.
    mgen_places: Mutex<mgen::Places>,
    /// The disconnected internal guider serving coach reports and incidents.
    offline: Mutex<Option<advanced::Offline>>,
}

impl ServiceState {
    fn backend(&self) -> Option<Backend> {
        self.active
            .lock()
            .as_ref()
            .map(|session| session.backend.clone())
    }

    fn rms_window(&self, from: Timestamp, to: Timestamp) -> Option<RmsMeta> {
        let guider = self.backend()?.guider();
        guider
            .status()
            .borrow()
            .pixel_scale_arcsec
            .filter(|scale| scale.is_finite() && *scale > 0.0)?;
        guider.rms_window(from, to)
    }
}

impl Drop for ServiceState {
    fn drop(&mut self) {
        if let Some(session) = self.active.get_mut().as_ref() {
            session.cancel.cancel();
        }
    }
}

/// Shared guider slot used by the API, capture jobs, and shutdown.
#[derive(Clone, Default)]
pub struct GuiderService {
    deps: Option<Arc<GuiderServiceDeps>>,
    inner: Arc<ServiceState>,
}

impl GuiderService {
    /// A disconnected service without equipment or profile dependencies.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Create a guider slot wired to the rest of the application.
    #[must_use]
    pub fn configured(deps: GuiderServiceDeps) -> Self {
        Self {
            deps: Some(Arc::new(deps)),
            ..Self::default()
        }
    }

    fn deps(&self) -> Result<&GuiderServiceDeps, GuiderError> {
        self.deps
            .as_deref()
            .ok_or_else(|| unsupported("guider configuration"))
    }

    fn backend(&self) -> Result<Backend, GuiderError> {
        self.inner.backend().ok_or(GuiderError::NotConnected)
    }

    fn require_active(&self) -> Result<Arc<dyn Guider>, GuiderError> {
        self.backend().map(|backend| backend.guider())
    }

    /// The active guider, if one is selected.
    #[must_use]
    pub fn active(&self) -> Option<Arc<dyn Guider>> {
        self.require_active().ok()
    }

    /// Source of the active guider.
    #[must_use]
    pub fn source(&self) -> Option<GuiderSource> {
        self.active().map(|guider| guider.source())
    }

    /// Current guider status.
    #[must_use]
    pub fn status(&self) -> GuiderStatus {
        let mut status = self.active().map_or_else(
            || {
                if let Some(source) = *self.inner.pending.lock() {
                    return GuiderStatus {
                        source,
                        state: GuiderState::Connecting,
                        ..GuiderStatus::default()
                    };
                }
                GuiderStatus {
                    source: self
                        .deps
                        .as_ref()
                        .map_or_else(GuiderSource::default, |deps| {
                            configured_source(deps.profiles.active().settings.guiding.source)
                        }),
                    ..GuiderStatus::default()
                }
            },
            |guider| guider.status().borrow().clone(),
        );
        let monitor = self.inner.monitor.lock();
        if let Some(progress) = &monitor.manual_settle {
            status.settling = true;
            status.settle = Some(progress.clone());
        }
        status
    }

    /// What the guider does on the way to guiding, for the progress of a job.
    #[must_use]
    pub fn activity(&self) -> Option<String> {
        let status = self.status();
        if let Some(settle) = status.settle.filter(|_| status.settling) {
            return Some(format!(
                "settling: {:.2} px off, {:.0} of {:.0} s",
                settle.distance_px, settle.time_s, settle.settle_time_s
            ));
        }
        match status.state {
            GuiderState::Looping | GuiderState::Selected => {
                Some("looking for a guide star".to_owned())
            }
            GuiderState::Calibrating => {
                let step = self
                    .active()
                    .and_then(|guider| guider.advanced()?.advanced_status().calibration_step)
                    .filter(|step| !step.is_empty());
                Some(step.map_or_else(
                    || "calibrating".to_owned(),
                    |step| format!("calibrating: {step}"),
                ))
            }
            GuiderState::Guiding => Some("guiding".to_owned()),
            _ => None,
        }
    }

    /// Select a guider source and connect, using the profile's source when omitted.
    pub async fn connect(
        &self,
        source: Option<GuiderSource>,
        ct: CancellationToken,
    ) -> Result<(), GuiderError> {
        let deps = self.deps()?;
        let _transition = self.transition(&ct).await?;
        let profile = deps.profiles.active();
        let source = source.unwrap_or_else(|| configured_source(profile.settings.guiding.source));
        let phd2_config =
            (source == GuiderSource::Phd2).then(|| phd2::config(&profile.settings.guiding.phd2));
        if self.matches_session(source, profile.id, phd2_config.as_ref()) {
            return Ok(());
        }
        self.disconnect_active(source != GuiderSource::Phd2).await?;
        let backend = match source {
            GuiderSource::Phd2 => Backend::Phd2(
                self.prepare_phd2(phd2::config(&profile.settings.guiding.phd2))
                    .await?,
            ),
            GuiderSource::Direct => {
                Backend::Direct(Arc::new(DirectGuider::new(DirectGuiderConfig {
                    mount: deps.equipment.mount(),
                    pixel_size_um: deps
                        .equipment
                        .camera()
                        .and_then(|camera| camera.state().capabilities)
                        .map_or(0.0, |caps| caps.pixel_size_um),
                    focal_length_mm: profile.settings.telescope.focal_length_mm,
                    minimum_dither_pixels: 0.0,
                })))
            }
            GuiderSource::Peer => {
                let mirror = deps.peer.clone().ok_or_else(|| {
                    unsupported("the peer guider (this instance is not a group follower)")
                })?;
                Backend::Peer(Arc::new(ferrosky_dev_peer::PeerGuider::new(mirror)))
            }
            GuiderSource::Mgen2 | GuiderSource::Mgen3 => {
                *self.inner.mgen_places.lock() = mgen::Places::default();
                Backend::Mgen(Arc::new(mgen::create(deps, &profile, source).await?))
            }
            GuiderSource::Internal | GuiderSource::Simulator => {
                let config = Self::internal_config(deps, &profile);
                let internal = if source == GuiderSource::Simulator {
                    SimGuider::new(SimGuiderConfig::new(config))
                        .internal()
                        .clone()
                } else {
                    InternalGuider::new(config)
                };
                Backend::Internal(Arc::new(internal))
            }
        };
        self.connect_backend(backend, profile.id, &ct).await
    }

    fn internal_config(deps: &GuiderServiceDeps, profile: &Profile) -> InternalGuiderConfig {
        let mut config = InternalGuiderConfig::new(&deps.guider_dir, profile.id.to_string());
        config.profile_name.clone_from(&profile.name);
        config
            .options
            .clone_from(&profile.settings.guiding.internal);
        config.options.gain = config.options.gain.or(profile.settings.guide_camera.gain);
        config.options.offset = config
            .options
            .offset
            .or(profile.settings.guide_camera.offset);
        config.fallback_focal_length_mm = profile.settings.telescope.focal_length_mm;
        config.guide_camera = deps.equipment.guide_camera();
        config.mount = deps.equipment.mount();
        config.rotator = deps.equipment.rotator();
        advanced::configure(&mut config, deps, profile);
        config
    }

    async fn transition(
        &self,
        ct: &CancellationToken,
    ) -> Result<tokio::sync::MutexGuard<'_, ()>, GuiderError> {
        tokio::select! {
            biased;
            () = ct.cancelled() => Err(GuiderError::Cancelled),
            guard = self.inner.transition.lock() => Ok(guard),
        }
    }

    fn matches_session(
        &self,
        source: GuiderSource,
        profile: Uuid,
        cfg: Option<&Phd2GuiderConfig>,
    ) -> bool {
        self.inner.active.lock().as_ref().is_some_and(|session| {
            let guider = session.backend.guider();
            session.profile_id == profile
                && guider.source() == source
                && guider.status().borrow().connected
                && !self
                    .deps
                    .as_ref()
                    .is_some_and(|deps| session.devices.outdated(source, &deps.equipment))
                && cfg.is_none_or(
                    |cfg| matches!(&session.backend, Backend::Phd2(phd2) if phd2.config() == *cfg),
                )
        })
    }

    async fn connect_backend(
        &self,
        backend: Backend,
        profile_id: Uuid,
        ct: &CancellationToken,
    ) -> Result<(), GuiderError> {
        let deps = self
            .deps
            .as_ref()
            .ok_or_else(|| unsupported("guider configuration"))?;
        let guider = backend.guider();
        let devices = BoundDevices::current(&deps.equipment);
        let last_backend_seq = guider
            .steps_after(0, usize::MAX)
            .last()
            .map_or(0, |step| step.seq);
        let mut pending = PendingConnection::start(&self.inner, deps, guider.source());
        let notes = guider.notifications();
        let result = match &backend {
            Backend::Internal(internal) if guider.source() == GuiderSource::Internal => {
                let lease = (deps.acquire_camera)(ct.clone()).await?;
                internal.connect_with_lease(lease, ct).await
            }
            _ => guider.connect(ct).await,
        };
        if let Err(error) = result {
            if let Backend::Phd2(phd2) = backend {
                *self.inner.detached_phd2.lock() = Some(phd2);
            }
            return Err(error);
        }
        if matches!(backend, Backend::Internal(_)) {
            // the connected guider owns the stores now
            self.inner.offline.lock().take();
        }
        let cancel = CancellationToken::new();
        let mut active = self.inner.active.lock();
        let pump = monitor::spawn(
            Arc::downgrade(&self.inner),
            deps.clone(),
            guider,
            notes,
            cancel.clone(),
            last_backend_seq,
        );
        *active = Some(Session {
            backend,
            devices,
            profile_id,
            cancel,
            pump,
        });
        pending.connected = true;
        Ok(())
    }

    async fn disconnect_active(&self, shutdown: bool) -> Result<(), GuiderError> {
        let backend = self.backend();
        match backend {
            Ok(Backend::Phd2(phd2)) => {
                phd2.disconnect_with(shutdown).await?;
                if !shutdown {
                    *self.inner.detached_phd2.lock() = Some(phd2);
                }
            }
            Ok(other) => other.guider().disconnect().await?,
            Err(GuiderError::NotConnected) => return Ok(()),
            Err(error) => return Err(error),
        }
        let session = self.inner.active.lock().take();
        if let Some(session) = session {
            session.cancel.cancel();
            let _ = session.pump.await;
            if let (Backend::Internal(guider), Some(deps)) = (&session.backend, &self.deps) {
                self.inner
                    .keep_offline(deps, session.profile_id, guider.clone());
            }
        }
        let mut monitor = self.inner.monitor.lock();
        monitor.frame = None;
        monitor.last_alert = None;
        monitor.last_star_lost = None;
        if let Some(deps) = &self.deps {
            (deps.clear_frame)();
        }
        Ok(())
    }

    /// Connect the active guider again when its mount or guide camera was replaced.
    async fn refresh_devices(&self, ct: &CancellationToken) -> Result<(), GuiderError> {
        let Some(deps) = &self.deps else {
            return Ok(());
        };
        let outdated = self.inner.active.lock().as_ref().and_then(|session| {
            let source = session.backend.guider().source();
            session
                .devices
                .outdated(source, &deps.equipment)
                .then_some(source)
        });
        if let Some(source) = outdated {
            tracing::info!("guiding equipment was connected again; the guider reconnects to it");
            self.connect(Some(source), ct.clone()).await?;
        }
        Ok(())
    }

    /// Stop and disconnect the active guider.
    pub async fn disconnect(&self) -> Result<(), GuiderError> {
        let _transition = self.inner.transition.lock().await;
        self.disconnect_active(true).await
    }

    /// Loop exposures without guiding.
    pub async fn start_looping(&self) -> Result<(), GuiderError> {
        self.refresh_devices(&CancellationToken::new()).await?;
        self.require_active()?.start_looping().await
    }

    /// Stop guiding and looping.
    pub async fn stop(&self) -> Result<(), GuiderError> {
        self.require_active()?.stop_looping().await
    }

    /// Start guiding, optionally forcing calibration, and wait for the settle.
    pub async fn start_guiding(
        &self,
        force_calibration: bool,
        settle: Option<SettleSpec>,
        ct: CancellationToken,
    ) -> Result<SettleReport, GuiderError> {
        self.refresh_devices(&ct).await?;
        let spec = self.settle_spec(settle)?;
        let _settle = self
            .inner
            .settle
            .try_lock()
            .map_err(|_| GuiderError::Busy)?;
        if let Backend::Mgen(guider) = self.backend()? {
            return self.start_mgen(&guider, force_calibration, spec, &ct).await;
        }
        self.require_active()?
            .start_guiding(force_calibration, spec, &ct)
            .await
    }

    /// Pause guiding.
    pub async fn pause(&self) -> Result<(), GuiderError> {
        self.require_active()?.set_paused(true).await
    }

    /// Resume guiding.
    pub async fn resume(&self) -> Result<(), GuiderError> {
        self.require_active()?.set_paused(false).await
    }

    /// Dither and settle with the profile's defaults.
    pub async fn dither(
        &self,
        request: DitherOverrides,
        ct: CancellationToken,
    ) -> Result<SettleReport, GuiderError> {
        let guider = self.require_active()?;
        let dither = self
            .dither_spec(request)
            .ok_or_else(|| unsupported("guider configuration"))?;
        let _settle = self
            .inner
            .settle
            .try_lock()
            .map_err(|_| GuiderError::Busy)?;
        if !dither.pixels.is_finite() || !(0.0..=100.0).contains(&dither.pixels) {
            return Err(invalid("dither amount must be between 0 and 100 pixels"));
        }
        validate_settle(dither.settle)?;
        guider.dither(dither, &ct).await
    }

    /// Resolve dither overrides against the active profile.
    #[must_use]
    pub fn dither_spec(&self, request: DitherOverrides) -> Option<DitherSpec> {
        let profile = self.deps.as_ref()?.profiles.active();
        let dither = &profile.settings.guiding.dither;
        Some(DitherSpec {
            pixels: request.pixels.unwrap_or(dither.pixels),
            ra_only: request.ra_only.unwrap_or(dither.ra_only),
            settle: request.settle.unwrap_or(SettleSpec {
                pixels: dither.settle.pixels,
                time_s: dither.settle.time_s,
                timeout_s: dither.settle.timeout_s,
            }),
        })
    }

    fn settle_spec(&self, settle: Option<SettleSpec>) -> Result<SettleSpec, GuiderError> {
        let spec = settle
            .or_else(|| {
                self.dither_spec(DitherOverrides::default())
                    .map(|dither| dither.settle)
            })
            .unwrap_or_default();
        validate_settle(spec)?;
        Ok(spec)
    }

    /// Wait for consecutive guide measurements within the settle tolerance.
    pub async fn settle(
        &self,
        settle: Option<SettleSpec>,
        ct: CancellationToken,
    ) -> Result<SettleReport, GuiderError> {
        let guider = self.require_active()?;
        let spec = self.settle_spec(settle)?;
        let _settle = self
            .inner
            .settle
            .try_lock()
            .map_err(|_| GuiderError::Busy)?;
        monitor::settle(&self.inner, self.deps()?, guider.as_ref(), spec, &ct).await
    }

    /// Current calibration.
    pub fn calibration(&self) -> Result<Option<CalibrationInfo>, GuiderError> {
        Ok(self.require_active()?.calibration())
    }

    /// Forget the calibration.
    pub async fn clear_calibration(&self) -> Result<(), GuiderError> {
        self.require_active()?.clear_calibration().await
    }

    /// Current lock position.
    pub fn lock_position(&self) -> Result<Option<LockPosition>, GuiderError> {
        Ok(self.require_active()?.status().borrow().lock_position)
    }

    /// Move the lock position to a coordinate or the nearest detected star.
    pub async fn set_lock_position(
        &self,
        position: LockPosition,
        exact: bool,
    ) -> Result<(), GuiderError> {
        validate_position(position.x, position.y)?;
        match self.backend()? {
            Backend::Internal(internal) => {
                let engine = internal.engine().ok_or(GuiderError::NotConnected)?;
                let frame = internal.latest_frame();
                if frame.as_ref().is_some_and(|frame| {
                    position.x >= f64::from(frame.width) || position.y >= f64::from(frame.height)
                }) {
                    return Err(invalid("lock position is outside the guide frame"));
                }
                let position = if exact {
                    position
                } else if let Some(star) = frame.and_then(|frame| {
                    let distance = |x: f64, y: f64| (x - position.x).hypot(y - position.y);
                    frame
                        .stars
                        .into_iter()
                        .min_by(|a, b| distance(a.x, a.y).total_cmp(&distance(b.x, b.y)))
                }) {
                    LockPosition {
                        x: star.x,
                        y: star.y,
                    }
                } else {
                    internal.select_star(position.x, position.y).await?;
                    return Ok(());
                };
                engine.set_lock_position(ferrosky_guide_engine::core::GuidePoint::new(
                    position.x, position.y,
                ));
            }
            Backend::Phd2(phd2) => {
                phd2.client()
                    .set_lock_position(position.x, position.y, exact)
                    .await?;
            }
            Backend::Direct(_) | Backend::Peer(_) | Backend::Mgen(_) => {
                return Err(unsupported("lock position"));
            }
        }
        Ok(())
    }

    /// Select the star nearest a position, or auto-select the best star.
    pub async fn select_star(
        &self,
        at: Option<(f64, f64)>,
    ) -> Result<Option<StarSelection>, GuiderError> {
        let guider = self.require_active()?;
        if let Some((x, y)) = at {
            validate_position(x, y)?;
            return guider.select_star(x, y).await.map(Some);
        }
        guider.auto_select_star().await?;
        let status = guider.status();
        let status = status.borrow();
        // Both backends publish the selected lock point as soon as selection succeeds. A
        // measured star may arrive on a later exposure, so return the known position first.
        let star = status.star.clone().or_else(|| {
            status.lock_position.map(|position| StarInfo {
                x: position.x,
                y: position.y,
                snr: 0.0,
                mass: 0.0,
                hfd: 0.0,
                is_primary: true,
                used: true,
                weight: 1.0,
                reject_reason: None,
            })
        });
        Ok(star.map(|star| StarSelection {
            star,
            secondary_stars: status.stars_used.saturating_sub(1),
        }))
    }

    /// Crop a square around the selected star from the latest frame.
    pub fn star_image(&self, size: u32) -> Result<GuideFrameSnapshot, GuiderError> {
        let backend = self.backend()?;
        let Backend::Internal(guider) = backend else {
            return Err(unsupported("guide frame"));
        };
        let mut frame = guider
            .latest_frame()
            .ok_or_else(|| invalid("no guide frame available"))?;
        if frame.lock_position.is_none() {
            frame.lock_position = guider.status().borrow().lock_position;
        }
        monitor::crop(frame, size)
    }

    /// Steps with sequence greater than `after`, and whether earlier steps were evicted.
    #[must_use]
    pub fn steps(&self, after: u64, limit: usize) -> (Vec<GuideStepRecord>, bool) {
        self.inner.monitor.lock().steps(after, limit)
    }

    /// Most recent guide steps, oldest first.
    #[must_use]
    pub fn history(&self, limit: usize) -> Vec<GuideStepRecord> {
        self.inner.monitor.lock().history(limit)
    }

    /// Last application-wide guide step sequence.
    #[must_use]
    pub fn last_step_seq(&self) -> u64 {
        self.inner.monitor.lock().last_step_seq()
    }

    /// Last alert from the active guider.
    #[must_use]
    pub fn last_alert(&self) -> Option<GuiderAlert> {
        self.inner.monitor.lock().last_alert.clone()
    }

    /// Latest lost-star notification from the active guider.
    #[must_use]
    pub fn last_star_lost(&self) -> Option<StarLostInfo> {
        self.inner.monitor.lock().last_star_lost.clone()
    }

    /// RMS over the exposure window.
    #[must_use]
    pub fn rms_window(&self, from: Timestamp, to: Timestamp) -> Option<RmsMeta> {
        self.inner.rms_window(from, to)
    }

    /// Supplies exposure RMS to imaging without taking ownership of the guider slot.
    pub(crate) fn rms_source(&self) -> ferrosky_imaging::service::GuiderRmsFn {
        let state = Arc::downgrade(&self.inner);
        Arc::new(move |from, to| state.upgrade()?.rms_window(from, to))
    }

    /// Latest guide frame.
    #[must_use]
    pub fn latest_frame(&self) -> Option<GuideFrameSnapshot> {
        self.latest_frame_with_id().map(|(frame, _)| frame)
    }

    /// Resource ID of the latest guide frame.
    #[must_use]
    pub fn latest_frame_id(&self) -> Option<Uuid> {
        self.inner.monitor.lock().frame.as_ref().map(|(id, _)| *id)
    }

    /// Latest guide image resource with metadata from the same frame.
    #[must_use]
    pub fn latest_frame_resource(&self) -> Option<(Uuid, GuideFrameSnapshot)> {
        self.inner.monitor.lock().frame.clone()
    }

    /// Latest snapshot and its resource ID.
    #[must_use]
    pub fn latest_frame_with_id(&self) -> Option<(GuideFrameSnapshot, Option<Uuid>)> {
        self.latest_frame_resource()
            .map(|(id, frame)| (frame, Some(id)))
    }

    /// Algorithm and engine parameters of the active guider.
    pub fn settings(&self) -> Result<Vec<GuiderSettingDescriptor>, GuiderError> {
        let guider = self.require_active()?;
        let advanced = guider
            .advanced()
            .ok_or_else(|| unsupported("guider settings"))?;
        Ok(advanced.settings())
    }

    /// Validate, persist, and apply a batch of native guider settings.
    pub fn set_settings(
        &self,
        values: &BTreeMap<String, String>,
    ) -> Result<Vec<GuiderSettingDescriptor>, GuiderError> {
        let _dark = self
            .inner
            .dark_build
            .try_lock()
            .map_err(|_| GuiderError::Busy)?;
        let (guider, profile_id) = {
            let active = self.inner.active.lock();
            let session = active.as_ref().ok_or(GuiderError::NotConnected)?;
            let Backend::Internal(guider) = &session.backend else {
                return Err(unsupported("guider settings"));
            };
            (guider.clone(), session.profile_id)
        };
        // actions (`ForgetPeriodicError`, `SimulateFault`) run now and are not persisted
        let actions: Vec<String> = guider
            .advanced()
            .ok_or_else(|| unsupported("guider settings"))?
            .settings()
            .into_iter()
            .filter(|item| item.kind == "action")
            .map(|item| item.name)
            .collect();
        let (actions, values): (BTreeMap<_, _>, BTreeMap<_, _>) = values
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .partition(|(key, _)| actions.iter().any(|name| name.eq_ignore_ascii_case(key)));
        if !values.is_empty() {
            self.persist_settings(&guider, profile_id, &values)?;
        }
        for (key, value) in &actions {
            ferrosky_guiding::AdvancedGuider::try_set_setting(guider.as_ref(), key, value)
                .map_err(GuiderError::InvalidState)?;
        }
        Ok(guider
            .advanced()
            .ok_or_else(|| unsupported("guider settings"))?
            .settings())
    }

    fn persist_settings(
        &self,
        guider: &InternalGuider,
        profile_id: Uuid,
        values: &BTreeMap<String, String>,
    ) -> Result<(), GuiderError> {
        let deps = self.deps()?;
        let active = deps.profiles.active();
        if active.id != profile_id {
            return Err(invalid("reconnect the guider to edit the active profile"));
        }
        let mut update = active.settings.guiding.internal.clone();
        for (key, value) in values {
            options::set(&mut update, key, value).map_err(GuiderError::InvalidState)?;
        }
        options::check_supported(&update).map_err(GuiderError::InvalidState)?;
        let state = guider.status().borrow().state;
        if update.binning != guider.options().binning
            && (state.is_guiding() || state == GuiderState::Calibrating)
        {
            return Err(invalid("stop guiding before changing binning"));
        }
        let saved = deps
            .profiles
            .update_settings(profile_id, |settings| settings.guiding.internal = update)
            .map_err(|error| invalid(error.to_string()))?;
        let mut live = saved.settings.guiding.internal.clone();
        live.gain = live.gain.or(saved.settings.guide_camera.gain);
        live.offset = live.offset.or(saved.settings.guide_camera.offset);
        guider.set_options(live)
    }

    /// Status of the dark library matching the connected native guide camera.
    pub fn dark_library(&self) -> Result<DarkLibraryDto, GuiderError> {
        let deps = self.deps()?;
        let Backend::Internal(guider) = self.backend()? else {
            return Err(unsupported("dark library"));
        };
        let mut dto = DarkLibraryDto {
            available: false,
            exposures_s: Vec::new(),
            from_phd2: false,
            created_at: None,
            status: None,
        };
        if guider.source() == GuiderSource::Simulator {
            return Ok(dto);
        }
        let options = guider.options();
        let camera = deps
            .equipment
            .guide_camera()
            .ok_or(GuiderError::NotConnected)?;
        let caps = camera
            .state()
            .capabilities
            .ok_or(GuiderError::NotConnected)?;
        let status = guider.status();
        let name = status
            .borrow()
            .camera_name
            .clone()
            .ok_or(GuiderError::NotConnected)?;
        let width = i32::try_from(caps.width).map_err(|_| invalid("invalid guide camera width"))?;
        let height =
            i32::try_from(caps.height).map_err(|_| invalid("invalid guide camera height"))?;
        let library = DarkLibraryFiles::new(&deps.guider_dir).load(
            &name,
            width,
            height,
            i32::from(options.binning.max(1)),
            options.gain.unwrap_or(-1),
            options.offset.unwrap_or(-1),
        );
        match library {
            DarkLoad::Found(library) => {
                dto.available = true;
                dto.exposures_s = library
                    .frames
                    .iter()
                    .map(|frame| frame.exposure_ms / 1000.0)
                    .collect();
                dto.exposures_s.sort_by(f64::total_cmp);
                dto.from_phd2 = library.from_phd2;
                dto.created_at = std::fs::metadata(library.source)
                    .and_then(|metadata| metadata.created())
                    .ok()
                    .and_then(|time| Timestamp::try_from(time).ok())
                    .map(Into::into);
            }
            DarkLoad::Mismatch(reason) => dto.status = Some(reason),
            DarkLoad::None => {}
        }
        Ok(dto)
    }

    /// Build a library with the covered guide scope and guider stopped.
    pub async fn build_dark_library(
        &self,
        request: DarkLibraryRequest,
        ct: CancellationToken,
    ) -> Result<(), GuiderError> {
        let guider = self.require_active()?;
        let advanced = guider
            .advanced()
            .ok_or_else(|| unsupported("dark library"))?;
        if !request.min_exposure_s.is_finite()
            || !request.max_exposure_s.is_finite()
            || request.min_exposure_s <= 0.0
            || request.max_exposure_s < request.min_exposure_s
            || request.frames_per_exposure == 0
        {
            return Err(invalid(
                "invalid dark library exposure range or frame count",
            ));
        }
        let _dark = self
            .inner
            .dark_build
            .try_lock()
            .map_err(|_| GuiderError::Busy)?;
        advanced
            .build_dark_library(
                request.min_exposure_s,
                request.max_exposure_s,
                request.frames_per_exposure,
                &ct,
            )
            .await
    }

    /// Available guide logs: the internal guider's and, read-only, PHD2's.
    pub fn logs(&self) -> Result<Vec<GuideLogFileDto>, GuiderError> {
        self.deps()?;
        Ok(self
            .guide_log_dirs()
            .list()
            .into_iter()
            .map(|(file, _)| file)
            .collect())
    }

    // ---- guide log viewer (T79) ----------------------------------------------------------

    fn guide_log_dirs(&self) -> guide_logs::GuideLogDirs {
        let guider_dir = self.deps.as_deref().map(|deps| deps.guider_dir.clone());
        // the internal guider writes the current night's log while it is connected
        let active = match (&guider_dir, self.inner.backend()) {
            (Some(dir), Some(Backend::Internal(_))) => Some(
                GuideLogFiles::new(dir)
                    .path_for_night(guide_log_night(jiff::ZonedDateTime::now().datetime())),
            ),
            _ => None,
        };
        guide_logs::GuideLogDirs {
            guider_dir,
            phd2_dirs: guide_logs::default_phd2_dirs(),
            active,
        }
    }

    /// The parsed guide log `name` (sessions, sections, statistics; no rows). Blocking.
    ///
    /// # Errors
    /// [`GuideLogError::NotFound`] for a name that is not listed, [`GuideLogError::Io`] when
    /// the file cannot be read.
    pub fn guide_log(&self, name: &str) -> Result<GuideLogDto, GuideLogError> {
        let (file, path) = self.guide_log_dirs().resolve(name)?;
        let log = self.inner.guide_log_cache.lock().parsed(&path)?;
        Ok(guide_logs::log_dto(file, &log))
    }

    /// Rows and markers of a section of session `session` of guide log `name`, downsampled to
    /// the query's `max`. Blocking.
    ///
    /// # Errors
    /// [`GuideLogError::NotFound`] for an unknown log, session or section,
    /// [`GuideLogError::Invalid`] for an empty time range, [`GuideLogError::Io`] when the file
    /// cannot be read.
    pub fn guide_log_samples(
        &self,
        name: &str,
        session: u32,
        query: &GuideLogSamplesQuery,
    ) -> Result<GuideLogSamplesDto, GuideLogError> {
        let (_, path) = self.guide_log_dirs().resolve(name)?;
        let log = self.inner.guide_log_cache.lock().parsed(&path)?;
        guide_logs::samples_dto(&log, session, query)
    }

    /// The listed guide log `name` and its path, for download. Blocking.
    ///
    /// # Errors
    /// [`GuideLogError::NotFound`] for a name that is not listed.
    pub fn guide_log_file(&self, name: &str) -> Result<(GuideLogFileDto, PathBuf), GuideLogError> {
        self.guide_log_dirs().resolve(name)
    }

    /// Stop the guider and any owned PHD2 process during daemon shutdown.
    pub async fn shutdown(&self) {
        let _transition = self.inner.transition.lock().await;
        if let Err(error) = self.disconnect_active(true).await {
            tracing::warn!(%error, "guider shutdown failed");
        }
        let detached = self.inner.detached_phd2.lock().take();
        if let Some(phd2) = detached
            && let Err(error) = phd2.disconnect_with(true).await
        {
            tracing::warn!(%error, "PHD2 shutdown failed");
        }
    }
}

fn configured_source(source: GuidingSource) -> GuiderSource {
    match source {
        GuidingSource::Internal => GuiderSource::Internal,
        GuidingSource::Phd2 => GuiderSource::Phd2,
        GuidingSource::Direct => GuiderSource::Direct,
        GuidingSource::Simulator => GuiderSource::Simulator,
        GuidingSource::Peer => GuiderSource::Peer,
        GuidingSource::Mgen2 => GuiderSource::Mgen2,
        GuidingSource::Mgen3 => GuiderSource::Mgen3,
    }
}

fn unsupported(operation: &str) -> GuiderError {
    GuiderError::Unsupported(operation.into())
}

fn invalid(message: impl Into<String>) -> GuiderError {
    GuiderError::InvalidState(message.into())
}

fn validate_settle(spec: SettleSpec) -> Result<(), GuiderError> {
    if !(0.1..=50.0).contains(&spec.pixels)
        || !(0.0..=600.0).contains(&spec.time_s)
        || !(1.0..=3600.0).contains(&spec.timeout_s)
        || spec.time_s > spec.timeout_s
    {
        return Err(invalid("invalid settle tolerance or duration"));
    }
    Ok(())
}

fn validate_position(x: f64, y: f64) -> Result<(), GuiderError> {
    if !x.is_finite() || !y.is_finite() || x < 0.0 || y < 0.0 {
        return Err(invalid(
            "guide star coordinates must be finite and nonnegative",
        ));
    }
    Ok(())
}
