// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Coach/CoachClosedLoopTests.cs (Harness, FlakyMount, SessionEnd)

//! The harness of `CoachClosedLoopTests`: simulator, guider, coach and an event recorder wired
//! together; sessions run in virtual time. Needs a multi-thread tokio runtime (the coach session
//! runs on its own thread while the guide loop runs without yielding).

use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use ferrosky_guide_engine::coach::GuidingCoach;
use ferrosky_guide_engine::coach::models::{CoachOptions, CoachStatus, coach_phases};
use ferrosky_guide_engine::coach::report_store::SimpleCoachHost;
use ferrosky_guide_engine::core::Time;
use ferrosky_guide_engine::core::directions::GuideDirection;
use ferrosky_guide_engine::core::hardware::{MountSnapshot, MountState, PulseError, PulseOutput};
use ferrosky_guide_engine::guiding::{
    GuideStepEvent, Guider, GuiderEvent, GuiderSettings, GuiderState, SettleParams,
};
use ferrosky_guide_engine::simulation::dotnet_random::DotnetRandom;
use ferrosky_guide_engine::simulation::scenario::SimulatorScenario;
use ferrosky_guide_engine::simulation::simulated_mount::SimulatedMount;
use ferrosky_guide_engine::simulation::simulator::Simulator;
use ferrosky_guide_engine::simulation::virtual_clock::VirtualClock;
use futures::future::BoxFuture;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use super::closed_loop::seconds_since;
use super::wall_clock_guard;

/// `new SettleParams(1.5, 10, 120)`.
pub const SETTLE: SettleParams = SettleParams::new(1.5, 10.0, 120.0);

/// An event callback (C# `OnEvent`).
pub type Callback = Box<dyn FnMut(&GuiderEvent) + Send>;

/// Runs once just before the session starts (C# `atStart`).
pub type AtStart = Box<dyn FnOnce(&Ctx) + Send>;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the handles of a test callback reach (the C# lambdas capture the harness).
#[derive(Clone)]
pub struct Ctx {
    /// The virtual clock.
    pub clock: Arc<VirtualClock>,
    /// The simulator.
    pub sim: Arc<Simulator>,
    /// The guider.
    pub guider: Arc<Guider>,
    /// The coach.
    pub coach: GuidingCoach,
    /// The flaky mount double, when requested.
    pub flaky: Option<Arc<FlakyMount>>,
}

#[derive(Default)]
struct Recorder {
    events: Mutex<Vec<GuiderEvent>>,
    finished_at: Mutex<Option<Time>>,
    pulsed_steps_after: AtomicI32,
    frames_after: AtomicI32,
    on_event: Mutex<Option<Callback>>,
    coach: OnceLock<GuidingCoach>,
}

/// The guider state right after a session (C# `SessionEnd`).
#[derive(Debug, Clone)]
pub struct SessionEnd {
    /// Guider state.
    pub state: GuiderState,
    /// The coach overlay was still set.
    pub overlay: bool,
    /// A coach hook was still installed.
    pub hook: bool,
    /// Guiding output enabled.
    pub output_enabled: bool,
    /// Effective settings.
    pub settings: GuiderSettings,
    /// Guide steps with pulses after the session.
    pub pulsed_steps_after: i32,
}

/// Wires simulator, guider, coach and an event recorder; runs sessions in virtual time.
pub struct Harness {
    /// Handles.
    pub ctx: Ctx,
    /// The host.
    pub host: Arc<SimpleCoachHost>,
    rec: Arc<Recorder>,
    finished: watch::Sender<Option<CoachStatus>>,
    /// Set by [`run`](Self::run).
    pub after_session: Option<SessionEnd>,
}

impl Harness {
    /// A harness on `scenario` (2 s exposures, the scenario's focal length, dither seed 5).
    pub fn new(
        scenario: SimulatorScenario,
        configure: Option<&dyn Fn(GuiderSettings) -> GuiderSettings>,
        flaky: bool,
    ) -> Self {
        let clock = Arc::new(VirtualClock::new(None));
        let focal_length_mm = scenario.camera.focal_length_mm;
        let sim = Arc::new(Simulator::with_virtual_clock(scenario, clock.clone()));
        let mut settings = GuiderSettings {
            focal_length_mm,
            exposure_ms: 2000.0,
            ..GuiderSettings::default()
        };
        if let Some(c) = configure {
            settings = c(settings);
        }
        let flaky = flaky.then(|| Arc::new(FlakyMount::new(sim.mount.clone(), clock.clone())));
        let (output, mount): (Arc<dyn PulseOutput>, Arc<dyn MountState>) = match &flaky {
            Some(f) => (f.clone(), f.clone()),
            None => (sim.mount.clone(), sim.mount.clone()),
        };
        let guider = Arc::new(Guider::new(
            sim.camera.clone(),
            output,
            mount,
            clock.clone(),
            settings,
            None,
            Some(5),
        ));
        guider.set_auto_start_loop(false);
        let host = Arc::new(SimpleCoachHost::new(guider.clone(), None));
        host.set_imaging_scale(Some(1.0));
        host.set_profile_name(Some("Test".to_owned()));
        let coach = GuidingCoach::new(guider.clone(), host.clone());
        let rec = Arc::new(Recorder::default());
        let _ = rec.coach.set(coach.clone());
        let (finished, _) = watch::channel(None);
        {
            let rec = rec.clone();
            let finished = finished.clone();
            guider.on_event(Arc::new(move |e: &GuiderEvent| {
                // a frame event carries the whole image: keeping every one would hold gigabytes
                if !matches!(e, GuiderEvent::FrameReady { .. }) {
                    lock(&rec.events).push(e.clone());
                }

                if let GuiderEvent::CoachStatus { t, status } = e
                    && status.phase != coach_phases::RUNNING
                    && status.phase != coach_phases::IDLE
                    && rec
                        .coach
                        .get()
                        .is_some_and(|c| c.status().session_id == status.session_id)
                {
                    lock(&rec.finished_at).get_or_insert(*t);
                    finished.send_if_modified(|v| {
                        if v.is_none() {
                            *v = Some((**status).clone());
                            true
                        } else {
                            false
                        }
                    });
                }

                let at = *lock(&rec.finished_at);
                if let Some(at) = at {
                    match e {
                        GuiderEvent::GuideStep(s)
                            if !s.coach_measurement
                                && s.t > at
                                && s.ra_duration + s.dec_duration > 0 =>
                        {
                            rec.pulsed_steps_after.fetch_add(1, Ordering::SeqCst);
                        }
                        GuiderEvent::FrameReady { t, .. } if *t > at => {
                            rec.frames_after.fetch_add(1, Ordering::SeqCst);
                        }
                        _ => {}
                    }
                }

                if let Some(cb) = lock(&rec.on_event).as_mut() {
                    cb(e);
                }
            }));
        }

        Self {
            ctx: Ctx {
                clock,
                sim,
                guider,
                coach,
                flaky,
            },
            host,
            rec,
            finished,
            after_session: None,
        }
    }

    /// Sets the event callback (C# `OnEvent = ...`).
    pub fn set_on_event(&self, f: impl FnMut(&GuiderEvent) + Send + 'static) {
        *lock(&self.rec.on_event) = Some(Box::new(f));
    }

    /// The recorded events (all but `FrameReady`).
    pub fn events(&self) -> Vec<GuiderEvent> {
        lock(&self.rec.events).clone()
    }

    /// The recorded guide steps.
    pub fn steps(&self) -> Vec<GuideStepEvent> {
        self.events()
            .into_iter()
            .filter_map(|e| match e {
                GuiderEvent::GuideStep(s) => Some(s),
                _ => None,
            })
            .collect()
    }

    /// The coach status events.
    pub fn coach_events(&self) -> Vec<(Time, CoachStatus)> {
        self.events()
            .into_iter()
            .filter_map(|e| match e {
                GuiderEvent::CoachStatus { t, status } => Some((t, *status)),
                _ => None,
            })
            .collect()
    }

    /// Seconds since the clock's epoch.
    pub fn seconds(&self, t: Time) -> f64 {
        seconds_since(self.ctx.clock.epoch(), t)
    }

    /// Starts guiding, runs the coach once settled (and `guide_first` later), waits for the
    /// session and a few guided frames afterwards.
    pub async fn run_from_guiding(
        &mut self,
        options: CoachOptions,
        virtual_budget: Option<Duration>,
        at_start: Option<AtStart>,
        expect_guiding: bool,
    ) -> CoachStatus {
        let ctx = self.ctx.clone();
        let mut previous = lock(&self.rec.on_event).take();
        let mut started = false;
        let mut settled: Option<Time> = None;
        let mut at_start = at_start;
        let mut options = Some(options);
        self.set_on_event(move |e| {
            if let Some(p) = previous.as_mut() {
                p(e);
            }

            if let GuiderEvent::SettleDone { t, .. } = e {
                settled.get_or_insert(*t);
            }

            if !started && settled.is_some() && matches!(e, GuiderEvent::GuideStep(_)) {
                started = true;
                if let Some(f) = at_start.take() {
                    f(&ctx);
                }
                let r = ctx.coach.start(options.take());
                assert!(r.accepted, "the coach starts: {:?}", r.message);
            }
        });

        drop(
            self.ctx
                .guider
                .start_guiding(SETTLE, false, CancellationToken::new()),
        );
        self.run(
            virtual_budget.unwrap_or(Duration::from_mins(60)),
            expect_guiding,
        )
        .await
    }

    /// Starts looping with a selected star (no guiding), then runs the coach.
    pub async fn run_from_looping(
        &mut self,
        options: CoachOptions,
        virtual_budget: Option<Duration>,
    ) -> CoachStatus {
        let ctx = self.ctx.clone();
        let mut previous = lock(&self.rec.on_event).take();
        let mut options = Some(options);
        self.set_on_event(move |e| {
            if let Some(p) = previous.as_mut() {
                p(e);
            }

            if options.is_some() && matches!(e, GuiderEvent::StarSelected { .. }) {
                let r = ctx.coach.start(options.take());
                assert!(r.accepted, "the coach starts: {:?}", r.message);
            }
        });

        self.ctx.guider.auto_select_star();
        self.run(virtual_budget.unwrap_or(Duration::from_mins(60)), false)
            .await
    }

    async fn run(&mut self, budget: Duration, expect_guiding: bool) -> CoachStatus {
        let c = &self.ctx;
        let deadline = c.clock.cancel_at(c.clock.elapsed() + budget);
        c.coach.set_loop_token(Some(deadline.clone()));
        c.guider.start_looping(deadline);
        let mut rx = self.finished.subscribe();
        let waited = tokio::time::timeout(
            wall_clock_guard::for_duration(budget),
            rx.wait_for(Option::is_some),
        )
        .await;
        let Ok(Ok(done)) = waited else {
            let st = c.coach.status();
            panic!(
                "TIMEOUT at {:.0}s: step {:?}, guider {:?}, loop {}; {}; trials {}",
                c.clock.elapsed_seconds(),
                st.step,
                c.guider.state(),
                c.guider.is_loop_running(),
                st.steps
                    .iter()
                    .map(|x| format!("{} {} {:?} {}", x.name, x.state, x.detail, x.progress))
                    .collect::<Vec<_>>()
                    .join("; "),
                st.trials
                    .iter()
                    .map(|t| format!("{} {} {}s {}f", t.id, t.state, t.elapsed_seconds, t.frames))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        };
        let status = done.clone().expect("finished");
        drop(done);
        tokio::time::timeout(Duration::from_mins(1), c.coach.completion())
            .await
            .expect("the session's restore completes");

        // let the guider run a little after the session (guiding resumed?), then stop
        let until = std::time::Instant::now() + Duration::from_secs(60);
        while c.guider.is_loop_running()
            && std::time::Instant::now() < until
            && if expect_guiding {
                self.rec.pulsed_steps_after.load(Ordering::SeqCst) < 5
            } else {
                self.rec.frames_after.load(Ordering::SeqCst) < 10
            }
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        self.after_session = Some(SessionEnd {
            state: c.guider.state(),
            overlay: c.guider.has_coach_overlay(),
            hook: c.guider.has_coach_hook(),
            output_enabled: c.guider.guiding_output_enabled(),
            settings: c.guider.settings(),
            pulsed_steps_after: self.rec.pulsed_steps_after.load(Ordering::SeqCst),
        });
        c.guider.stop_capture().await;
        status
    }

    /// Temporary settings removed, guiding output on, host settings unchanged and guiding
    /// resumed.
    pub fn assert_restored_and_guiding(&self, expect_guiding: bool) {
        let a = self.after_session.as_ref().expect("a session ran");
        assert!(!a.overlay, "temporary settings are removed");
        assert!(!a.hook, "no measurement hook remains");
        assert!(a.output_enabled, "guiding output is re-enabled");
        assert_eq!(
            a.settings,
            self.ctx.guider.base_settings(),
            "the effective settings are the host settings again"
        );
        if expect_guiding {
            assert!(
                matches!(
                    a.state,
                    GuiderState::Guiding | GuiderState::LostLock | GuiderState::Reacquiring
                ),
                "guiding after the session, was {:?}",
                a.state
            );
            assert!(
                a.pulsed_steps_after >= 5,
                "guiding with corrections continues after the session ({})",
                a.pulsed_steps_after
            );
        }
    }
}

struct FlakyState {
    rng: DotnetRandom,
    windows: Vec<(f64, f64, bool)>,
    busy_until: f64,
    next_random: f64,
    was_busy: bool,
    busy_after_pulse: Option<(f64, f64)>,
    random_busy_per_minute: f64,
    busy_reports: i32,
}

/// INDI-like mount state double around the simulated mount: reports "slewing" for a while after
/// pulses, at random moments or in forced windows (without moving), and tracking off in forced
/// windows.
pub struct FlakyMount {
    inner: Arc<SimulatedMount>,
    clock: Arc<VirtualClock>,
    s: Mutex<FlakyState>,
}

impl FlakyMount {
    fn new(inner: Arc<SimulatedMount>, clock: Arc<VirtualClock>) -> Self {
        Self {
            inner,
            clock,
            s: Mutex::new(FlakyState {
                rng: DotnetRandom::new(17),
                windows: Vec::new(),
                busy_until: f64::NEG_INFINITY,
                next_random: f64::NAN,
                was_busy: false,
                busy_after_pulse: None,
                random_busy_per_minute: 0.0,
                busy_reports: 0,
            }),
        }
    }

    /// Sets the busy time after each pulse (min, max seconds).
    pub fn set_busy_after_pulse(&self, v: Option<(f64, f64)>) {
        lock(&self.s).busy_after_pulse = v;
    }

    /// Sets the random busy reports per minute.
    pub fn set_random_busy_per_minute(&self, v: f64) {
        lock(&self.s).random_busy_per_minute = v;
    }

    /// Number of times the double started to report a condition.
    pub fn busy_reports(&self) -> i32 {
        lock(&self.s).busy_reports
    }

    /// Reports slewing from `from` for `duration`.
    pub fn slewing(&self, from: Time, duration: Duration) {
        self.add(from, duration, false);
    }

    /// Reports tracking off from `from` for `duration`.
    pub fn tracking_off(&self, from: Time, duration: Duration) {
        self.add(from, duration, true);
    }

    fn add(&self, from: Time, duration: Duration, tracking: bool) {
        let start = seconds_since(self.clock.epoch(), from);
        lock(&self.s)
            .windows
            .push((start, start + duration.as_secs_f64(), tracking));
    }
}

impl PulseOutput for FlakyMount {
    fn name(&self) -> String {
        PulseOutput::name(self.inner.as_ref())
    }

    fn is_connected(&self) -> bool {
        PulseOutput::is_connected(self.inner.as_ref())
    }

    fn supports_simultaneous_pulses(&self) -> bool {
        self.inner.supports_simultaneous_pulses()
    }

    fn pulse<'a>(
        &'a self,
        dir: GuideDirection,
        duration_ms: i32,
        ct: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), PulseError>> {
        Box::pin(async move {
            self.inner.pulse(dir, duration_ms, ct).await?;
            let mut s = lock(&self.s);
            if let Some((min, max)) = s.busy_after_pulse {
                let r = s.rng.next_double();
                s.busy_until = s
                    .busy_until
                    .max(self.clock.elapsed_seconds() + min + r * (max - min));
            }
            Ok(())
        })
    }
}

impl MountState for FlakyMount {
    fn snapshot(&self) -> MountSnapshot {
        let m = self.inner.snapshot();
        let mut s = lock(&self.s);
        let now = self.clock.elapsed_seconds();
        if s.random_busy_per_minute > 0.0 {
            if s.next_random.is_nan() {
                let r = s.rng.next_double();
                s.next_random = now + 60.0 / s.random_busy_per_minute * r;
            }

            if now >= s.next_random {
                let r = s.rng.next_double();
                s.busy_until = s.busy_until.max(now + 1.0 + 2.0 * r);
                let r = s.rng.next_double();
                s.next_random = now + 60.0 / s.random_busy_per_minute * (0.5 + r);
            }
        }

        let slewing =
            now < s.busy_until || s.windows.iter().any(|w| !w.2 && now >= w.0 && now < w.1);
        let tracking_off = s.windows.iter().any(|w| w.2 && now >= w.0 && now < w.1);
        let busy = slewing || tracking_off;
        if busy && !s.was_busy {
            s.busy_reports += 1;
        }

        s.was_busy = busy;
        MountSnapshot {
            is_slewing: m.is_slewing || slewing,
            is_tracking: m.is_tracking && !tracking_off,
            ..m
        }
    }
}
