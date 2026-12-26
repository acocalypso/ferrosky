// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The GNSS service (M14, T137): runs a [`GnssReader`] while the active profile configures a
//! receiver, keeps the newest fix and publishes `gnss.state`.
//!
//! The reader is a dedicated OS thread (serial and gpsd reads block), so nothing here blocks a
//! tokio worker. With `source: none` no thread exists and the watcher task only waits for a
//! profile change.

use crate::events::Event;
use ferrosky_core::bus::{Emitter, EventBus};
use ferrosky_gnss::{Fix, FixQuality, GnssError, GnssEvent, GnssReader, GnssSource, ReaderEnv};
use ferrosky_profile::ProfileStore;
use ferrosky_profile::settings::{GnssSettings, GnssSourceKind};
use ferrosky_proto::{GnssFixDto, GnssFixQuality, GnssStateDto, GnssStateKind, Timestamp};
use parking_lot::Mutex;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

/// A fix no older than this counts as current for a sync.
pub const FRESH_FIX_AGE: Duration = Duration::from_secs(15);

struct State {
    source: Option<GnssSource>,
    source_name: Option<&'static str>,
    kind: GnssStateKind,
    reason: Option<String>,
    detail: Option<String>,
    fix: Option<Fix>,
    since: jiff::Timestamp,
}

struct Inner {
    profiles: Arc<ProfileStore>,
    state: Mutex<State>,
    reader: Mutex<Option<GnssReader>>,
    /// Serialises [`GnssService::apply`], which the watcher task and the readers of the state
    /// both call.
    applying: Mutex<()>,
    env: ReaderEnv,
    clock: Arc<dyn ferrosky_core::clock::Clock>,
    events: Emitter<Arc<GnssStateDto>>,
    changed: watch::Sender<u64>,
}

/// Handle to the GNSS service. Cheap to clone.
#[derive(Clone)]
pub struct GnssService(Arc<Inner>);

/// Map profile settings to a reader source; `None` when no receiver is configured.
#[must_use]
pub fn source_of(settings: &GnssSettings) -> Option<(GnssSource, &'static str)> {
    match settings.source {
        GnssSourceKind::None => None,
        GnssSourceKind::NmeaSerial => Some((
            GnssSource::SerialNmea {
                port: Some(settings.serial_port.trim().to_owned()).filter(|p| !p.is_empty()),
                baud: Some(settings.baud).filter(|b| *b != 0),
            },
            "nmeaSerial",
        )),
        GnssSourceKind::Gpsd => Some((
            GnssSource::GpsdTcp {
                host: settings.gpsd_host.trim().to_owned(),
                port: settings.gpsd_port,
            },
            "gpsd",
        )),
    }
}

/// The source kinds this build can read, for `GET /system/capabilities`.
#[must_use]
pub fn source_kinds() -> Vec<String> {
    let mut kinds = Vec::new();
    if crate::serial_ports::SUPPORTED {
        kinds.push("nmeaSerial".to_owned());
    }
    kinds.push("gpsd".to_owned());
    kinds
}

fn quality_dto(quality: FixQuality) -> GnssFixQuality {
    match quality {
        FixQuality::Gps => GnssFixQuality::Gps,
        FixQuality::Dgps => GnssFixQuality::Dgps,
        FixQuality::Pps => GnssFixQuality::Pps,
        FixQuality::RtkFixed => GnssFixQuality::RtkFixed,
        FixQuality::RtkFloat => GnssFixQuality::RtkFloat,
        FixQuality::Estimated => GnssFixQuality::Estimated,
    }
}

/// The wire form of a fix.
#[must_use]
pub fn fix_dto(fix: &Fix) -> GnssFixDto {
    GnssFixDto {
        latitude_deg: fix.latitude_deg,
        longitude_deg: fix.longitude_deg,
        elevation_m: fix.elevation_m,
        utc: fix.utc.map(Timestamp),
        quality: quality_dto(fix.quality),
        satellites: fix.satellites,
        hdop: fix.hdop,
        received_at: Timestamp(fix.received_at),
    }
}

impl GnssService {
    /// Start the service for the active profile and follow later profile changes until
    /// `shutdown`. Must run inside a tokio runtime.
    #[must_use]
    pub fn start(
        profiles: &Arc<ProfileStore>,
        bus: &EventBus<Event>,
        clock: Arc<dyn ferrosky_core::clock::Clock>,
        env: ReaderEnv,
        shutdown: CancellationToken,
    ) -> Self {
        let (changed, _) = watch::channel(0);
        let service = Self(Arc::new(Inner {
            profiles: profiles.clone(),
            state: Mutex::new(State {
                source: None,
                source_name: None,
                kind: GnssStateKind::Off,
                reason: None,
                detail: None,
                fix: None,
                since: clock.now(),
            }),
            reader: Mutex::new(None),
            applying: Mutex::new(()),
            env,
            clock,
            events: bus.emitter(|dto: Arc<GnssStateDto>| Event::Gnss(dto)),
            changed,
        }));
        let mut profile = profiles.subscribe();
        service.apply(&profile.borrow().settings.gnss);
        let watcher = service.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = shutdown.cancelled() => break,
                    changed = profile.changed() => {
                        if changed.is_err() {
                            break;
                        }
                        let settings = profile.borrow_and_update().settings.gnss.clone();
                        watcher.apply(&settings);
                    }
                }
            }
            watcher.stop();
        });
        service
    }

    /// Bring the reader in line with the active profile now. The watcher task does this on every
    /// profile change; readers of the state call it first so that a request that follows a
    /// settings change never sees the old configuration.
    fn reconcile(&self) {
        let profile = self.0.profiles.active();
        self.apply(&profile.settings.gnss);
    }

    /// Start, replace or stop the reader so that it matches `settings`. Does nothing when the
    /// configured source did not change.
    pub fn apply(&self, settings: &GnssSettings) {
        let _serialised = self.0.applying.lock();
        let wanted = source_of(settings);
        {
            let state = self.0.state.lock();
            if state.source == wanted.as_ref().map(|(source, _)| source.clone()) {
                return;
            }
        }
        if let Some(old) = self.0.reader.lock().take() {
            // The thread notices within one read timeout; its late events are dropped.
            old.signal_stop();
        }
        let now = self.0.clock.now();
        let dto = {
            let mut state = self.0.state.lock();
            state.source = wanted.as_ref().map(|(source, _)| source.clone());
            state.source_name = wanted.as_ref().map(|(_, name)| *name);
            state.fix = None;
            state.reason = None;
            state.detail = None;
            state.kind = if wanted.is_some() {
                GnssStateKind::Searching
            } else {
                GnssStateKind::Off
            };
            state.since = now;
            self.dto_of(&state)
        };
        self.publish(dto);
        let Some((source, _)) = wanted else { return };
        let service = self.clone();
        let generation = source.clone();
        let sink = Arc::new(move |event: GnssEvent| service.handle(&generation, event));
        match GnssReader::spawn(source.clone(), self.0.env.clone(), sink) {
            Ok(reader) => *self.0.reader.lock() = Some(reader),
            Err(error) => {
                tracing::error!(%error, "cannot start the GNSS reader thread");
                self.fail(&GnssError::Io(error.to_string()));
            }
        }
    }

    /// Stop the reader (daemon shutdown).
    pub fn stop(&self) {
        if let Some(reader) = self.0.reader.lock().take() {
            reader.signal_stop();
        }
    }

    fn dto_of(&self, state: &State) -> Arc<GnssStateDto> {
        let base_now = (self.0.env.now)();
        Arc::new(GnssStateDto {
            state: state.kind,
            source: state.source_name.map(str::to_owned),
            reason: state.reason.clone(),
            detail: state.detail.clone(),
            fix: state.fix.as_ref().map(fix_dto),
            fix_age_s: state.fix.as_ref().map(|fix| {
                (base_now.as_millisecond() - fix.received_at.as_millisecond()) as f64 / 1000.0
            }),
            since: Timestamp(state.since),
        })
    }

    fn publish(&self, dto: Arc<GnssStateDto>) {
        self.0.events.emit(dto);
        self.0.changed.send_modify(|n| *n += 1);
    }

    fn fail(&self, error: &GnssError) {
        let dto = {
            let mut state = self.0.state.lock();
            Self::set_error(&mut state, error, self.0.clock.now()).then(|| self.dto_of(&state))
        };
        if let Some(dto) = dto {
            self.publish(dto);
        }
    }

    /// Returns true when kind or reason changed.
    fn set_error(state: &mut State, error: &GnssError, now: jiff::Timestamp) -> bool {
        let reason = Some(error.reason().to_owned());
        let changed = state.kind != GnssStateKind::Error || state.reason != reason;
        state.detail = Some(error.detail());
        if changed {
            state.kind = GnssStateKind::Error;
            state.reason = reason;
            state.since = now;
        }
        changed
    }

    fn handle(&self, generation: &GnssSource, event: GnssEvent) {
        let now = self.0.clock.now();
        let dto = {
            let mut state = self.0.state.lock();
            if state.source.as_ref() != Some(generation) {
                return;
            }
            let changed = match event {
                GnssEvent::Searching => false,
                GnssEvent::Connected(detail) => {
                    let changed = state.kind == GnssStateKind::Error;
                    if changed {
                        state.kind = GnssStateKind::Searching;
                        state.reason = None;
                        state.since = now;
                    }
                    if state.kind == GnssStateKind::Searching {
                        state.detail = Some(format!("connected: {detail}"));
                    }
                    changed
                }
                GnssEvent::NoFix(reason) => {
                    let changed = state.kind != GnssStateKind::Searching;
                    if changed {
                        state.kind = GnssStateKind::Searching;
                        state.reason = None;
                        state.since = now;
                    }
                    state.detail = Some(reason);
                    changed
                }
                GnssEvent::Fix(fix) => {
                    let changed = state.kind != GnssStateKind::Fix;
                    if changed {
                        state.kind = GnssStateKind::Fix;
                        state.reason = None;
                        state.detail = None;
                        state.since = now;
                    }
                    state.fix = Some(fix);
                    changed
                }
                GnssEvent::Error(error) => Self::set_error(&mut state, &error, now),
            };
            // Every fix refreshes the stored one; only changes of the state are announced.
            self.0.changed.send_modify(|n| *n += 1);
            changed.then(|| self.dto_of(&state))
        };
        if let Some(dto) = dto {
            self.0.events.emit(dto);
        }
    }

    /// The current state, with the age of the fix computed now.
    #[must_use]
    pub fn state(&self) -> GnssStateDto {
        self.reconcile();
        let state = self.0.state.lock();
        self.dto_of(&state).as_ref().clone()
    }

    /// The newest fix and its age, regardless of the state.
    #[must_use]
    pub fn latest_fix(&self) -> Option<(Fix, Duration)> {
        self.reconcile();
        let state = self.0.state.lock();
        let fix = state.fix.clone()?;
        let base_now = (self.0.env.now)();
        let age = base_now.duration_since(fix.received_at).unsigned_abs();
        Some((fix, age))
    }

    /// The newest fix when the service is in state `fix` and the fix is at most
    /// [`FRESH_FIX_AGE`] old.
    #[must_use]
    pub fn fresh_fix(&self) -> Option<Fix> {
        self.reconcile();
        let in_fix = self.0.state.lock().kind == GnssStateKind::Fix;
        let (fix, age) = self.latest_fix()?;
        (in_fix && age <= FRESH_FIX_AGE).then_some(fix)
    }

    /// Whether a receiver is configured.
    #[must_use]
    pub fn configured(&self) -> bool {
        self.reconcile();
        self.0.state.lock().kind != GnssStateKind::Off
    }

    /// Wait for a fresh fix. `None` after `timeout`, or at once when no receiver is configured.
    pub async fn wait_for_fix(&self, timeout: Duration) -> Option<Fix> {
        let mut changes = self.0.changed.subscribe();
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if let Some(fix) = self.fresh_fix() {
                return Some(fix);
            }
            if !self.configured() {
                return None;
            }
            match tokio::time::timeout_at(deadline, changes.changed()).await {
                Ok(Ok(())) => {}
                _ => return self.fresh_fix(),
            }
        }
    }
}
