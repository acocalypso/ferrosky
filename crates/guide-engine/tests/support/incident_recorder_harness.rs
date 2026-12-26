// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Incidents/IncidentRecorderTests.cs

//! The `Harness` of `IncidentRecorderTests` (also used by `IncidentRecorderBenchmarks`): a
//! simulator, a guider with a store in a temp folder and an event recorder. Included with
//! `#[path]` next to `mod support;`.

#![allow(dead_code, reason = "each test binary uses a subset")]

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use ferrosky_guide_engine::core::Time;
use ferrosky_guide_engine::guiding::{
    GuideStepEvent, Guider, GuiderEvent, GuiderSettings, SettleParams,
};
use ferrosky_guide_engine::incidents::{
    Incident, IncidentFrameRecord, IncidentStore, IncidentStoreOptions, IncidentTags,
};
use ferrosky_guide_engine::simulation::scenario::SimulatorScenario;
use ferrosky_guide_engine::simulation::simulator::Simulator;
use ferrosky_guide_engine::simulation::virtual_clock::VirtualClock;
use tokio_util::sync::CancellationToken;

use crate::support::wall_clock_guard;

/// `new SettleParams(1.5, 10, 120)`.
pub const SETTLE: SettleParams = SettleParams::new(1.5, 10.0, 120.0);

type Action = Box<dyn FnMut() + Send>;
type Callback = Box<dyn FnMut(&GuiderEvent) + Send>;
type Steps = Arc<Mutex<Vec<(usize, Option<Action>)>>>;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A simulator, a guider with a store in a temp folder and an event recorder.
pub struct Harness {
    /// The virtual clock.
    pub clock: Arc<VirtualClock>,
    /// The simulator.
    pub sim: Arc<Simulator>,
    /// The guider.
    pub guider: Arc<Guider>,
    /// The store.
    pub store: Arc<IncidentStore>,
    /// The store folder.
    pub directory: PathBuf,
    events: Arc<Mutex<Vec<GuiderEvent>>>,
    at_steps: Steps,
    on_event: Arc<Mutex<Option<Callback>>>,
    /// C# `LastGuidingRecord`, set by [`Harness::run_for`].
    pub last_guiding_record: Mutex<Option<IncidentFrameRecord>>,
}

impl Harness {
    /// A harness on `scenario` with 2 s exposures; `configure` changes the settings.
    pub fn new(
        scenario: SimulatorScenario,
        configure: Option<&dyn Fn(GuiderSettings) -> GuiderSettings>,
    ) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let clock = Arc::new(VirtualClock::new(None));
        let focal_length_mm = scenario.camera.focal_length_mm;
        let sim = Arc::new(Simulator::with_virtual_clock(scenario, clock.clone()));
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let directory = std::env::temp_dir().join(format!(
            "pins-incidents-{}-{nanos}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let store = Arc::new(IncidentStore::new(
            directory.clone(),
            IncidentStoreOptions {
                simulator_budget_bytes: 100_000 * IncidentStoreOptions::MB,
                simulator_max_incidents: 100,
                ..IncidentStoreOptions::default()
            },
            Some(Box::new(|_| u64::MAX)),
        ));
        let mut settings = GuiderSettings {
            focal_length_mm,
            exposure_ms: 2000.0,
            ..GuiderSettings::default()
        };
        if let Some(c) = configure {
            settings = c(settings);
        }
        let guider = Arc::new(Guider::new(
            sim.camera.clone(),
            sim.mount.clone(),
            sim.mount.clone(),
            clock.clone(),
            settings,
            None,
            Some(5),
        ));
        guider.set_auto_start_loop(false);
        guider.set_incident_store(
            Some(store.clone()),
            Some(Box::new(|| IncidentTags {
                profile_name: Some("Test".to_owned()),
                guide_camera: Some("Simulator".to_owned()),
                mount: Some("Simulator".to_owned()),
                simulator: true,
                ..IncidentTags::default()
            })),
        );

        let events: Arc<Mutex<Vec<GuiderEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let at_steps: Steps = Arc::new(Mutex::new(Vec::new()));
        let on_event: Arc<Mutex<Option<Callback>>> = Arc::new(Mutex::new(None));
        {
            let (events, at_steps, on_event) = (events.clone(), at_steps.clone(), on_event.clone());
            let settled = Arc::new(AtomicBool::new(false));
            let guide_steps = Arc::new(Mutex::new(0usize));
            guider.on_event(Arc::new(move |e: &GuiderEvent| {
                // a frame event carries the whole image: keeping every one would hold gigabytes
                if !matches!(e, GuiderEvent::FrameReady { .. }) {
                    lock(&events).push(e.clone());
                }
                if matches!(e, GuiderEvent::SettleDone { .. }) {
                    settled.store(true, Ordering::SeqCst);
                }
                if let GuiderEvent::GuideStep(GuideStepEvent {
                    is_settling: false, ..
                }) = e
                    && settled.load(Ordering::SeqCst)
                {
                    let n = {
                        let mut g = lock(&guide_steps);
                        *g += 1;
                        *g
                    };
                    let due: Vec<Action> = lock(&at_steps)
                        .iter_mut()
                        .filter(|(s, _)| *s == n)
                        .filter_map(|(_, a)| a.take())
                        .collect();
                    for mut a in due {
                        a();
                    }
                }
                if let Some(cb) = lock(&on_event).as_mut() {
                    cb(e);
                }
            }));
        }

        Self {
            clock,
            sim,
            guider,
            store,
            directory,
            events,
            at_steps,
            on_event,
            last_guiding_record: Mutex::new(None),
        }
    }

    /// Sets the event callback (C# `OnEvent`).
    pub fn set_on_event(&self, f: impl FnMut(&GuiderEvent) + Send + 'static) {
        *lock(&self.on_event) = Some(Box::new(f));
    }

    /// The recorded events (all but `FrameReady`).
    pub fn events(&self) -> Vec<GuiderEvent> {
        lock(&self.events).clone()
    }

    /// Runs `action` on the loop at the n-th guide step after the first settling.
    pub fn at_guide_step(&self, step: usize, action: impl FnMut() + Send + 'static) {
        lock(&self.at_steps).push((step, Some(Box::new(action))));
    }

    /// Starts guiding (the outcome is not awaited, C# `_ =`).
    pub fn start_guiding(&self) {
        drop(
            self.guider
                .start_guiding(SETTLE, false, CancellationToken::new()),
        );
    }

    /// Runs the loop for `duration` of virtual time.
    pub async fn run_for(&self, duration: Duration) {
        let ct = self.clock.cancel_at(self.clock.elapsed() + duration);
        self.guider.start_looping(ct);
        wall_clock_guard::within(self.guider.wait_for_loop(), duration).await;
        let last = self.events().into_iter().rev().find_map(|e| match e {
            GuiderEvent::GuideStep(s) => Some(s),
            _ => None,
        });
        if let Some(last) = last {
            *lock(&self.last_guiding_record) = Some(IncidentFrameRecord {
                frame: last.frame,
                time: last.t,
                exposure_ms: 1000.0,
                state: ferrosky_guide_engine::guiding::GuiderState::Guiding,
                star_found: true,
                lock: Some(last.lock_position),
                star: Some(last.star_position),
                ra_distance_raw: Some(last.ra_distance_raw),
                dec_distance_raw: Some(last.dec_distance_raw),
                stars: last.stars,
                ..IncidentFrameRecord::default()
            });
        }
    }

    /// Stored incidents with their frames, newest first, once all saves finished.
    pub async fn incidents(&self) -> Vec<Incident> {
        self.guider.flush_incidents().await;
        self.store
            .list()
            .into_iter()
            .filter_map(|s| self.store.get(&s.id))
            .collect()
    }

    /// Seconds of `t` since the clock's epoch.
    #[allow(clippy::cast_precision_loss, reason = "C# TimeSpan.TotalSeconds")]
    pub fn seconds(&self, t: Time) -> f64 {
        secs(t, self.clock.epoch())
    }

    /// Prints the incident (C# `Describe`).
    pub fn describe(&self, i: &Incident) {
        println!(
            "{}: {:?}, {:.0}-{:.0} s, {} frames, end {:?}, occurrences {}, {:.1} MB",
            i.id,
            i.kind,
            self.seconds(i.start),
            self.seconds(i.end),
            i.frame_count,
            i.end_reason,
            i.occurrences,
            i.size_bytes as f64 / 1e6
        );
        for t in &i.triggers {
            println!(
                "  trigger {:.0} s frame {:?}: {:?} {:?} {} {:?}",
                self.seconds(t.time),
                t.frame,
                t.kind,
                t.code,
                t.message,
                t.detail
            );
        }
        for m in &i.markers {
            println!(
                "  marker {:.0} s frame {:?}: {:?} {:?}",
                self.seconds(m.time),
                m.frame,
                m.marker_type,
                m.text
            );
        }
        if let Some(d) = &i.diagnosis {
            println!("  DIAGNOSIS {:?}: {}", d.cause, d.message);
            for e in &d.evidence {
                println!("    evidence {} frame {:?}: {}", e.code, e.frame, e.message);
            }
        }
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        // a save may still be finishing
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

/// `(a - b).TotalSeconds`.
#[allow(clippy::cast_precision_loss, reason = "C# TimeSpan.TotalSeconds")]
pub fn secs(a: Time, b: Time) -> f64 {
    ((a.as_nanosecond() - b.as_nanosecond()) / 100) as f64 / 1e7
}
