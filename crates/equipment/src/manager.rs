// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! `DeviceManager`: one slot per device kind with discovery, selection and connection.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use ferrosky_core::CancellationToken;
use ferrosky_core::bus::Emitter;
use ferrosky_core::clock::{Clock, SystemClock};
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::frame::FramePool;
use ferrosky_core::kind::DeviceKind;
use parking_lot::{Mutex, RwLock};

use crate::actor::{ActorCtx, J2000Fn, default_to_j2000};
use crate::claims::{ClaimConfig, DeviceClaim, DeviceClaimConflict};
use crate::descriptor::{DeviceDescriptor, DeviceSummary, DisconnectReason};
use crate::event::EquipmentEvent;
use crate::explain::explain;
use crate::handle::{
    AnyHandle, CameraHandle, DomeHandle, FilterWheelHandle, FlatDeviceHandle, FocuserHandle,
    MountHandle, RotatorHandle, SafetyMonitorHandle, SwitchHandle, WeatherHandle,
};
use crate::provider::DeviceProvider;

/// Environment shared with every actor the manager creates.
#[derive(Clone)]
pub struct ManagerConfig {
    /// Event sink.
    pub emitter: Emitter<EquipmentEvent>,
    /// Time source.
    pub clock: Arc<dyn Clock>,
    /// Frame pool for camera drivers.
    pub frame_pool: FramePool,
    /// Actor poll interval (`app.pollingIntervalS`).
    pub poll_interval: Duration,
    /// Per-provider discovery timeout.
    pub discovery_timeout: Duration,
    /// Disconnect timeout.
    pub disconnect_timeout: Duration,
    /// Coordinate conversion for mounts.
    pub to_j2000: J2000Fn,
    /// Shared claim store for backends that expose physical identities.
    pub claims: Option<ClaimConfig>,
}

impl Default for ManagerConfig {
    fn default() -> Self {
        Self {
            emitter: Emitter::noop(),
            clock: Arc::new(SystemClock),
            frame_pool: FramePool::new(4),
            poll_interval: Duration::from_secs(1),
            discovery_timeout: Duration::from_secs(5),
            disconnect_timeout: Duration::from_secs(10),
            to_j2000: Arc::new(default_to_j2000),
            claims: None,
        }
    }
}

#[derive(Default)]
struct Slot {
    available: Vec<DeviceDescriptor>,
    selected: Option<String>,
    handle: Option<AnyHandle>,
    actor_token: Option<CancellationToken>,
    claim_release: Option<CancellationToken>,
    connecting: Option<CancellationToken>,
    /// Connected at the client's request and not disconnected since.
    wanted: bool,
    /// Open the next device of this slot read-only (profile `readOnly`; mounts only).
    read_only: bool,
}

struct Inner {
    cfg: ManagerConfig,
    providers: RwLock<Vec<Arc<dyn DeviceProvider>>>,
    slots: Mutex<HashMap<DeviceKind, Slot>>,
    discovery_generation: AtomicU64,
    root: CancellationToken,
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.root.cancel();
    }
}

struct PendingConnect<'a> {
    inner: &'a Inner,
    kind: DeviceKind,
    completed: bool,
}

impl Drop for PendingConnect<'_> {
    fn drop(&mut self) {
        if !self.completed
            && let Some(slot) = self.inner.slots.lock().get_mut(&self.kind)
        {
            slot.connecting = None;
            slot.handle = None;
            slot.claim_release = None;
            if let Some(shutdown) = slot.actor_token.take() {
                shutdown.cancel();
            }
        }
    }
}

struct OpenDevice {
    handle: AnyHandle,
    shutdown: CancellationToken,
    claim_release: Option<CancellationToken>,
}

/// A connected device opened with [`DeviceManager::open_detached`]. Dropping it stops the
/// actor, which disconnects the driver and releases its hardware claim.
pub struct DetachedDevice {
    handle: AnyHandle,
    shutdown: CancellationToken,
}

impl DetachedDevice {
    /// Handle of the open device.
    #[must_use]
    pub fn handle(&self) -> &AnyHandle {
        &self.handle
    }
}

impl Drop for DetachedDevice {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

/// Owns one slot per [`DeviceKind`]: cached discovery, selection, and the connected actor.
/// Cheap to clone.
#[derive(Clone)]
pub struct DeviceManager {
    inner: Arc<Inner>,
}

impl DeviceManager {
    /// New manager without providers.
    #[must_use]
    pub fn new(cfg: ManagerConfig) -> Self {
        Self {
            inner: Arc::new(Inner {
                cfg,
                providers: RwLock::new(Vec::new()),
                slots: Mutex::new(HashMap::new()),
                discovery_generation: AtomicU64::new(0),
                root: CancellationToken::new(),
            }),
        }
    }

    /// Add a backend.
    pub fn register_provider(&self, p: Arc<dyn DeviceProvider>) {
        self.inner.providers.write().push(p);
    }

    /// Cached discovery result for a slot.
    #[must_use]
    pub fn available(&self, kind: DeviceKind) -> Vec<DeviceDescriptor> {
        self.inner
            .slots
            .lock()
            .get(&kind)
            .map_or_else(Vec::new, |s| s.available.clone())
    }

    /// Cached devices with the current across-instance claim owner, when one exists.
    pub async fn available_with_claims(
        &self,
        kind: DeviceKind,
    ) -> DeviceResult<Vec<DeviceDescriptor>> {
        self.with_claims(self.available(kind)).await
    }

    /// Check for an existing claim on a known device before queueing a connect job.
    /// The later atomic acquisition remains authoritative if the owner changes.
    pub async fn check_connect_claim(&self, kind: DeviceKind, id: &str) -> DeviceResult<()> {
        if self
            .handle(kind)
            .is_some_and(|handle| handle.is_connected() && handle.descriptor().id == id)
        {
            return Ok(());
        }
        let descriptors = self
            .available(kind)
            .into_iter()
            .filter(|descriptor| descriptor.id == id)
            .collect();
        for descriptor in self.with_claims(descriptors).await? {
            if let Some(owner) = descriptor.claimed_by {
                return Err(DeviceClaimConflict { owner }.into());
            }
        }
        Ok(())
    }

    fn provider(&self, descriptor: &DeviceDescriptor) -> Option<Arc<dyn DeviceProvider>> {
        self.inner
            .providers
            .read()
            .iter()
            .find(|provider| provider.backend() == descriptor.backend)
            .cloned()
    }

    /// The physical identity behind a device id, as its backend claims it: equal keys mean the
    /// same hardware. `None` for devices that several programs may use at once. Contacts nothing.
    #[must_use]
    pub fn claim_key(&self, kind: DeviceKind, id: &str) -> Option<String> {
        let known = self.available(kind).into_iter().find(|d| d.id == id);
        let descriptor = known
            .or_else(|| {
                let providers = self.inner.providers.read();
                providers.iter().find_map(|p| p.resolve(kind, id))
            })
            .unwrap_or_else(|| {
                let backend = id.split(':').next().unwrap_or_default();
                DeviceDescriptor::new(id, id, backend, kind)
            });
        self.provider(&descriptor)?.claim_key(&descriptor)
    }

    fn claim_config(&self) -> DeviceResult<ClaimConfig> {
        self.inner.cfg.claims.clone().ok_or_else(|| {
            DeviceError::new(
                ErrorKind::Internal,
                "hardware claim store is not configured",
            )
        })
    }

    async fn with_claims(
        &self,
        mut descriptors: Vec<DeviceDescriptor>,
    ) -> DeviceResult<Vec<DeviceDescriptor>> {
        let keys: Vec<_> = descriptors
            .iter()
            .map(|descriptor| {
                self.provider(descriptor)
                    .and_then(|provider| provider.claim_key(descriptor))
            })
            .collect();
        if !keys.iter().any(Option::is_some) {
            return Ok(descriptors);
        }
        let cfg = self.claim_config()?;
        tokio::task::spawn_blocking(move || {
            let mut owners = HashMap::new();
            for (descriptor, key) in descriptors.iter_mut().zip(keys) {
                if let Some(key) = key {
                    let owner = match owners.entry(key) {
                        std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                        std::collections::hash_map::Entry::Vacant(entry) => {
                            let owner = cfg.owner(entry.key())?;
                            entry.insert(owner)
                        }
                    };
                    descriptor.claimed_by.clone_from(owner);
                }
            }
            Ok(descriptors)
        })
        .await
        .map_err(blocking_error)?
    }

    /// Ask every provider (in parallel, each with the discovery timeout) and cache the result.
    /// Emits `AvailableChanged` when the list changed. A failing provider is logged and skipped.
    pub async fn rescan(&self, kind: DeviceKind) -> DeviceResult<Vec<DeviceDescriptor>> {
        let generation = self.inner.discovery_generation.load(Ordering::Acquire);
        let providers: Vec<_> = self.inner.providers.read().clone();
        let timeout = self.inner.cfg.discovery_timeout;
        let results = futures::future::join_all(providers.iter().map(|p| async move {
            let r = tokio::time::timeout(timeout, p.discover(kind)).await;
            (p.backend().to_owned(), r)
        }))
        .await;
        let mut items: Vec<DeviceDescriptor> = Vec::new();
        for (backend, r) in results {
            match r {
                Ok(Ok(list)) => items.extend(list),
                Ok(Err(e)) => tracing::warn!(%backend, ?kind, error = %e, "discovery failed"),
                Err(_) => tracing::warn!(%backend, ?kind, "discovery timed out"),
            }
        }
        for d in &mut items {
            d.kind = kind;
            d.claimed_by = None;
        }
        items.sort_by(|a, b| a.id.cmp(&b.id));
        items.dedup_by(|a, b| a.id == b.id);
        let changed = {
            let mut slots = self.inner.slots.lock();
            let slot = slots.entry(kind).or_default();
            if self.inner.discovery_generation.load(Ordering::Acquire) == generation {
                let changed = slot.available != items;
                slot.available.clone_from(&items);
                changed
            } else {
                // An endpoint changed while the scan was in flight.
                items.clone_from(&slot.available);
                false
            }
        };
        let items = self.with_claims(items).await?;
        if changed && self.inner.discovery_generation.load(Ordering::Acquire) == generation {
            self.inner
                .cfg
                .emitter
                .emit(EquipmentEvent::AvailableChanged {
                    kind,
                    items: items.clone(),
                });
        }
        Ok(items)
    }

    /// Forget cached descriptors belonging to a backend whose endpoint changed or stopped.
    pub async fn invalidate_backend(&self, backend: &str) {
        let changed: Vec<_> = {
            let mut slots = self.inner.slots.lock();
            self.inner
                .discovery_generation
                .fetch_add(1, Ordering::Release);
            slots
                .iter_mut()
                .filter_map(|(&kind, slot)| {
                    let previous = slot.available.len();
                    slot.available.retain(|item| item.backend != backend);
                    (slot.available.len() != previous).then(|| (kind, slot.available.clone()))
                })
                .collect()
        };
        for (kind, items) in changed {
            let items = self.with_claims(items.clone()).await.unwrap_or(items);
            self.inner
                .cfg
                .emitter
                .emit(EquipmentEvent::AvailableChanged { kind, items });
        }
    }

    /// Select the device used by a later `connect(kind, None, ..)`.
    pub fn select(&self, kind: DeviceKind, device_id: Option<String>) {
        self.inner.slots.lock().entry(kind).or_default().selected = device_id;
    }

    /// Open the next mount connected in `kind` read-only (profile `devices.<kind>.readOnly`).
    /// Honoured only for `alpaca` and `indi` mounts: the device is polled but every write is
    /// refused with `PeerReadOnly`, and the cross-instance hardware claim is skipped so a
    /// second instance can read the same mount.
    pub fn set_read_only(&self, kind: DeviceKind, read_only: bool) {
        self.inner.slots.lock().entry(kind).or_default().read_only = read_only;
    }

    /// Whether the next connect of `kind` is requested read-only, see
    /// [`DeviceManager::set_read_only`].
    #[must_use]
    pub fn read_only(&self, kind: DeviceKind) -> bool {
        self.inner
            .slots
            .lock()
            .get(&kind)
            .is_some_and(|slot| slot.read_only)
    }

    /// Selected device ID.
    #[must_use]
    pub fn selected(&self, kind: DeviceKind) -> Option<String> {
        self.inner
            .slots
            .lock()
            .get(&kind)
            .and_then(|s| s.selected.clone())
    }

    /// Handle of the open device in a slot, if its actor is still running.
    #[must_use]
    pub fn handle(&self, kind: DeviceKind) -> Option<AnyHandle> {
        let mut slots = self.inner.slots.lock();
        let slot = slots.get_mut(&kind)?;
        if slot.handle.as_ref().is_some_and(|h| !h.is_alive()) {
            slot.handle = None;
            slot.actor_token = None;
            slot.claim_release = None;
        }
        slot.handle.clone()
    }

    /// Whether the slot's device dropped out on its own. False after a requested disconnect.
    #[must_use]
    pub fn is_lost(&self, kind: DeviceKind) -> bool {
        self.inner.slots.lock().get(&kind).is_some_and(|slot| {
            slot.wanted
                && !slot
                    .handle
                    .as_ref()
                    .is_some_and(|handle| handle.is_alive() && handle.is_connected())
        })
    }

    /// Camera handle of the camera slot.
    #[must_use]
    pub fn camera(&self) -> Option<CameraHandle> {
        self.handle(DeviceKind::Camera)?.as_camera().cloned()
    }

    /// Camera handle of the guide camera slot.
    #[must_use]
    pub fn guide_camera(&self) -> Option<CameraHandle> {
        self.handle(DeviceKind::GuideCamera)?.as_camera().cloned()
    }

    /// Mount handle.
    #[must_use]
    pub fn mount(&self) -> Option<MountHandle> {
        self.handle(DeviceKind::Mount)?.as_mount().cloned()
    }

    /// Focuser handle.
    #[must_use]
    pub fn focuser(&self) -> Option<FocuserHandle> {
        self.handle(DeviceKind::Focuser)?.as_focuser().cloned()
    }

    /// Filter wheel handle.
    #[must_use]
    pub fn filter_wheel(&self) -> Option<FilterWheelHandle> {
        self.handle(DeviceKind::FilterWheel)?
            .as_filter_wheel()
            .cloned()
    }

    /// Rotator handle.
    #[must_use]
    pub fn rotator(&self) -> Option<RotatorHandle> {
        self.handle(DeviceKind::Rotator)?.as_rotator().cloned()
    }

    /// Dome handle.
    #[must_use]
    pub fn dome(&self) -> Option<DomeHandle> {
        self.handle(DeviceKind::Dome)?.as_dome().cloned()
    }

    /// Flat device handle.
    #[must_use]
    pub fn flat_device(&self) -> Option<FlatDeviceHandle> {
        self.handle(DeviceKind::FlatDevice)?
            .as_flat_device()
            .cloned()
    }

    /// Switch handle.
    #[must_use]
    pub fn switch(&self) -> Option<SwitchHandle> {
        self.handle(DeviceKind::Switch)?.as_switch().cloned()
    }

    /// Weather handle.
    #[must_use]
    pub fn weather(&self) -> Option<WeatherHandle> {
        self.handle(DeviceKind::Weather)?.as_weather().cloned()
    }

    /// Safety monitor handle.
    #[must_use]
    pub fn safety_monitor(&self) -> Option<SafetyMonitorHandle> {
        self.handle(DeviceKind::SafetyMonitor)?
            .as_safety_monitor()
            .cloned()
    }

    /// Summary of one slot.
    #[must_use]
    pub fn summary(&self, kind: DeviceKind) -> DeviceSummary {
        if let Some(h) = self.handle(kind) {
            return h.summary();
        }
        let slots = self.inner.slots.lock();
        let slot = slots.get(&kind);
        let selected = slot.and_then(|s| s.selected.clone());
        let name = selected.as_ref().and_then(|id| {
            slot?
                .available
                .iter()
                .find(|d| &d.id == id)
                .map(|d| d.name.clone())
        });
        DeviceSummary {
            kind,
            connected: false,
            device_id: selected,
            name,
            faulted: false,
        }
    }

    /// Summaries of all twelve kinds.
    #[must_use]
    pub fn summaries(&self) -> Vec<DeviceSummary> {
        DeviceKind::ALL.iter().map(|k| self.summary(*k)).collect()
    }

    /// Open and connect a device in a slot (the selected one when `device_id` is `None`).
    ///
    /// - A different device already open in the slot: `Conflict`.
    /// - An instance-local device open in another slot: `Conflict`.
    /// - A physical device held under another connection: `DeviceClaimed`.
    /// - The same device already connected here: `Ok`.
    /// - Cancelling `ct` (or [`cancel_connect`](Self::cancel_connect)) aborts and returns
    ///   `Cancelled`, leaving the slot empty.
    pub async fn connect(
        &self,
        kind: DeviceKind,
        device_id: Option<&str>,
        ct: &CancellationToken,
    ) -> DeviceResult<AnyHandle> {
        let id = match device_id {
            Some(id) => id.to_owned(),
            None => self
                .selected(kind)
                .ok_or_else(|| DeviceError::invalid("no device selected"))?,
        };
        let token = ct.child_token();
        let existing = {
            let mut slots = self.inner.slots.lock();
            for (k, s) in slots.iter() {
                if *k != kind
                    && s.claim_release.is_none()
                    && s.handle
                        .as_ref()
                        .is_some_and(|h| h.is_alive() && h.descriptor().id == id)
                {
                    return Err(DeviceError::new(
                        ErrorKind::Conflict,
                        format!("{id} is already open as {}", k.api_path()),
                    ));
                }
            }
            let slot = slots.entry(kind).or_default();
            if slot.connecting.is_some() {
                return Err(DeviceError::busy("a connect is already in progress"));
            }
            if slot.handle.as_ref().is_some_and(|h| !h.is_alive()) {
                slot.handle = None;
                slot.actor_token = None;
                slot.claim_release = None;
            }
            if let Some(h) = &slot.handle {
                if h.descriptor().id != id {
                    return Err(DeviceError::new(
                        ErrorKind::Conflict,
                        format!(
                            "{} is already connected as {}",
                            h.descriptor().id,
                            kind.api_path()
                        ),
                    ));
                }
                if h.is_connected() {
                    return Ok(h.clone());
                }
            }
            slot.connecting = Some(token.clone());
            slot.handle.clone()
        };
        let mut pending = PendingConnect {
            inner: &self.inner,
            kind,
            completed: false,
        };
        let device = self
            .connect_inner(kind, &id, existing, &token)
            .await
            .map_err(explain)?;
        let mut slots = self.inner.slots.lock();
        if token.is_cancelled() {
            device.shutdown.cancel();
            return Err(DeviceError::cancelled());
        }
        let slot = slots.entry(kind).or_default();
        slot.connecting = None;
        slot.wanted = true;
        slot.handle = Some(device.handle.clone());
        slot.actor_token = Some(device.shutdown);
        slot.claim_release = device.claim_release;
        slot.selected = Some(id);
        pending.completed = true;
        Ok(device.handle)
    }

    async fn connect_inner(
        &self,
        kind: DeviceKind,
        id: &str,
        existing: Option<AnyHandle>,
        token: &CancellationToken,
    ) -> DeviceResult<OpenDevice> {
        if let Some(handle) = existing {
            connect_handle(&handle, token).await?;
            let slots = self.inner.slots.lock();
            let slot = slots.get(&kind);
            let shutdown = slot
                .and_then(|slot| slot.actor_token.clone())
                .unwrap_or_else(|| self.inner.root.child_token());
            return Ok(OpenDevice {
                handle,
                shutdown,
                claim_release: slot.and_then(|slot| slot.claim_release.clone()),
            });
        }
        self.open_device(kind, id, token).await
    }

    async fn lookup_device(
        &self,
        kind: DeviceKind,
        id: &str,
        token: &CancellationToken,
    ) -> DeviceResult<(DeviceDescriptor, Arc<dyn DeviceProvider>)> {
        let mut desc = self.available(kind).into_iter().find(|d| d.id == id);
        if desc.is_none() {
            let items = tokio::select! {
                biased;
                () = token.cancelled() => return Err(DeviceError::cancelled()),
                result = self.rescan(kind) => result?,
            };
            desc = items.into_iter().find(|d| d.id == id);
        }
        if desc.is_none() {
            // an unlisted alias of a listed device (see `DeviceProvider::resolve`)
            desc = self
                .inner
                .providers
                .read()
                .iter()
                .find_map(|p| p.resolve(kind, id));
        }
        let mut desc = desc.ok_or_else(|| {
            DeviceError::new(ErrorKind::NotFound, format!("device {id} not found"))
                .with_reason("device-not-found")
                .with_arg("id", id)
        })?;
        desc.claimed_by = None;
        let provider = self.provider(&desc).ok_or_else(|| {
            DeviceError::new(
                ErrorKind::NotFound,
                format!("no provider for backend {}", desc.backend),
            )
            .with_reason("device-driver-missing")
            .with_arg("driver", &desc.backend)
            .with_arg(
                "detail",
                format!("no provider for backend {}", desc.backend),
            )
        })?;
        Ok((desc, provider))
    }

    async fn open_device(
        &self,
        kind: DeviceKind,
        id: &str,
        token: &CancellationToken,
    ) -> DeviceResult<OpenDevice> {
        let (mut desc, provider) = self.lookup_device(kind, id, token).await?;
        if kind == DeviceKind::Mount
            && matches!(desc.backend.as_str(), "alpaca" | "indi")
            && self.read_only(kind)
        {
            desc.read_only = true;
        }
        // A read-only open never writes, so it does not take the hardware claim.
        let claim_key = if desc.read_only {
            None
        } else {
            provider.claim_key(&desc)
        };
        let claim = match claim_key {
            Some(key) => Some(
                self.acquire_claim(key, kind, desc.id.clone(), token)
                    .await?,
            ),
            None => None,
        };
        let claim_release = claim.as_ref().map(DeviceClaim::released);
        let actor_token = self.inner.root.child_token();
        let stop_actor = actor_token.clone().drop_guard();
        let cfg = &self.inner.cfg;
        let ctx = ActorCtx {
            kind,
            descriptor: desc,
            emitter: cfg.emitter.clone(),
            clock: cfg.clock.clone(),
            frame_pool: cfg.frame_pool.clone(),
            poll_interval: cfg.poll_interval,
            shutdown: actor_token.clone(),
            to_j2000: cfg.to_j2000.clone(),
            claim,
            driver_slot: None,
        };
        let connected = async {
            let handle = tokio::select! {
                biased;
                () = token.cancelled() => return Err(DeviceError::cancelled()),
                result = provider.open(ctx) => result?,
            };
            connect_handle(&handle, token).await?;
            Ok(handle)
        }
        .await;
        match connected {
            Ok(handle) => Ok(OpenDevice {
                handle,
                shutdown: stop_actor.disarm(),
                claim_release,
            }),
            Err(error) => {
                drop(stop_actor);
                if let Some(release) = claim_release {
                    let _ = tokio::time::timeout(cfg.disconnect_timeout, release.cancelled()).await;
                }
                Err(error)
            }
        }
    }

    /// Show a disconnected device's native setup dialog.
    ///
    /// The hardware claim stays held until the dialog returns. Cancellation can stop the
    /// operation before the native dialog opens.
    pub async fn setup_dialog(
        &self,
        kind: DeviceKind,
        id: &str,
        token: &CancellationToken,
    ) -> DeviceResult<()> {
        if self.handle(kind).is_some() {
            return Err(DeviceError::busy(
                "disconnect the device before opening its setup dialog",
            ));
        }
        let (descriptor, provider) = self.lookup_device(kind, id, token).await?;
        if !descriptor.has_setup_dialog {
            return Err(DeviceError::not_supported("device setup dialog"));
        }
        let claim = match provider.claim_key(&descriptor) {
            Some(key) => Some(
                self.acquire_claim(key, kind, descriptor.id.clone(), token)
                    .await?,
            ),
            None => None,
        };
        if token.is_cancelled() {
            return Err(DeviceError::cancelled());
        }
        // Retain the hardware claim if the requesting future disappears while the
        // driver's native dialog is open.
        let timeout = self.inner.cfg.disconnect_timeout;
        tokio::spawn(async move {
            let released = claim.as_ref().map(DeviceClaim::released);
            let result = provider.setup_dialog(&descriptor).await;
            drop(claim);
            if let Some(released) = released {
                let _ = tokio::time::timeout(timeout, released.cancelled()).await;
            }
            result
        })
        .await
        .map_err(blocking_error)?
        .map_err(explain)
    }

    async fn acquire_claim(
        &self,
        key: String,
        kind: DeviceKind,
        device_id: String,
        token: &CancellationToken,
    ) -> DeviceResult<DeviceClaim> {
        let cfg = self.claim_config()?;
        let since = self.inner.cfg.clock.now();
        let runtime = tokio::runtime::Handle::current();
        tokio::select! {
            biased;
            () = token.cancelled() => Err(DeviceError::cancelled()),
            result = tokio::task::spawn_blocking(move || cfg.acquire(&key, kind, device_id, since, runtime)) => result.map_err(blocking_error)?,
        }
    }

    /// Cancel a connect in progress in a slot.
    pub fn cancel_connect(&self, kind: DeviceKind) {
        if let Some(t) = self
            .inner
            .slots
            .lock()
            .get(&kind)
            .and_then(|s| s.connecting.clone())
        {
            t.cancel();
        }
    }

    /// Disconnect and close the device of a slot (idempotent). Times out after
    /// `disconnect_timeout` with `Timeout`; the actor is stopped regardless.
    pub async fn disconnect(&self, kind: DeviceKind) -> DeviceResult<()> {
        self.disconnect_with(kind, DisconnectReason::User).await
    }

    async fn disconnect_with(
        &self,
        kind: DeviceKind,
        reason: DisconnectReason,
    ) -> DeviceResult<()> {
        let (handle, token, claim_release) = {
            let mut slots = self.inner.slots.lock();
            let Some(slot) = slots.get_mut(&kind) else {
                return Ok(());
            };
            if let Some(connecting) = &slot.connecting {
                connecting.cancel();
            }
            slot.wanted = false;
            (
                slot.handle.take(),
                slot.actor_token.take(),
                slot.claim_release.take(),
            )
        };
        let Some(handle) = handle else {
            return Ok(());
        };
        let stop_actor = token.map(CancellationToken::drop_guard);
        let disconnect = async move {
            let result = handle.disconnect(reason).await;
            drop(stop_actor);
            if let Some(release) = claim_release {
                release.cancelled().await;
            }
            result
        };
        tokio::time::timeout(self.inner.cfg.disconnect_timeout, disconnect)
            .await
            .unwrap_or_else(|_| Err(DeviceError::new(ErrorKind::Timeout, "disconnect timed out")))
    }

    /// Open and connect a device outside the slots, for example as a member of a hub
    /// device. Discovery, aliases and hardware claims work as for [`Self::connect`]. A
    /// device that is open in a slot is refused. Dropping the result stops the actor.
    pub async fn open_detached(
        &self,
        kind: DeviceKind,
        id: &str,
        ct: &CancellationToken,
    ) -> DeviceResult<DetachedDevice> {
        {
            let slots = self.inner.slots.lock();
            for (k, s) in slots.iter() {
                if s.handle
                    .as_ref()
                    .is_some_and(|h| h.is_alive() && h.descriptor().id == id)
                {
                    return Err(DeviceError::new(
                        ErrorKind::Conflict,
                        format!("{id} is already open as {}", k.api_path()),
                    ));
                }
            }
        }
        let device = self.open_device(kind, id, ct).await.map_err(explain)?;
        Ok(DetachedDevice {
            handle: device.handle,
            shutdown: device.shutdown,
        })
    }

    /// Disconnect everything with reason `Shutdown` and stop all actors.
    pub async fn shutdown(&self) {
        for kind in DeviceKind::ALL {
            let _ = self.disconnect_with(kind, DisconnectReason::Shutdown).await;
        }
        self.inner.root.cancel();
    }
}

fn blocking_error(error: tokio::task::JoinError) -> DeviceError {
    DeviceError::new(ErrorKind::Internal, "hardware claim task failed").with_source(error)
}

async fn connect_handle(handle: &AnyHandle, token: &CancellationToken) -> DeviceResult<()> {
    tokio::select! {
        biased;
        () = token.cancelled() => Err(DeviceError::cancelled()),
        result = handle.connect(token) => result,
    }
}
