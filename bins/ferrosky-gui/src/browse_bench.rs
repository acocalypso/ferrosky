// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Opt-in frame timing of the real window while it browses the recent exposures.
//!
//! `FERROSKY_MEASURE_BROWSING=<report.json>` opens Capture, waits for at least three exposures,
//! pans and zooms one image, steps through the exposures, writes the report and closes the window.

use crate::capture;
use crate::viewer::View;
use eframe::egui;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Frames drawn before the timing starts.
const WARMUP: usize = 60;
/// Length of the pan and zoom part.
const PAN: Duration = Duration::from_secs(10);
/// Image changes in the stepping part, and the time between them.
const STEPS: usize = 24;
const STEP: Duration = Duration::from_millis(750);

#[derive(Default)]
struct Series {
    interval_ms: Vec<f32>,
    cpu_ms: Vec<f32>,
}

impl Series {
    fn push(&mut self, interval: Duration, cpu: Option<f32>) {
        self.interval_ms.push(interval.as_secs_f32() * 1000.0);
        self.cpu_ms.extend(cpu.map(|seconds| seconds * 1000.0));
    }

    fn report(&self) -> Value {
        let summary = |values: &[f32]| {
            let mut sorted = values.to_vec();
            sorted.sort_by(f32::total_cmp);
            let at = |q: usize| sorted.get((sorted.len().max(1) - 1) * q / 100).copied();
            json!({"median": at(50), "p95": at(95), "p99": at(99), "max": sorted.last()})
        };
        let total: f32 = self.interval_ms.iter().sum();
        // A frame that took longer than one and a half refreshes at 60 Hz was seen as a stutter.
        let late = self.interval_ms.iter().filter(|ms| **ms > 25.0).count();
        json!({
            "frames": self.interval_ms.len(),
            "fps": self.interval_ms.len() as f32 * 1000.0 / total.max(1.0),
            "intervalMs": summary(&self.interval_ms),
            "cpuMs": summary(&self.cpu_ms),
            "framesOver25Ms": late,
        })
    }
}

/// State of one measurement.
pub(super) struct Bench {
    report: PathBuf,
    last: Instant,
    frames: usize,
    started: Option<Instant>,
    pan: Series,
    steps: Series,
    stepped: usize,
    next_step: Instant,
    changed: Option<Instant>,
    load_ms: Vec<f32>,
    image: Value,
}

impl Bench {
    /// The measurement requested through the environment.
    pub(super) fn from_env() -> Option<Box<Self>> {
        let report = std::env::var_os("FERROSKY_MEASURE_BROWSING")?;
        Some(Box::new(Self {
            report: report.into(),
            last: Instant::now(),
            frames: 0,
            started: None,
            pan: Series::default(),
            steps: Series::default(),
            stepped: 0,
            next_step: Instant::now(),
            changed: None,
            load_ms: Vec::new(),
            image: Value::Null,
        }))
    }

    /// Drive the capture workspace by one frame. Returns `true` when the report is written.
    pub(super) fn frame(
        &mut self,
        ctx: &egui::Context,
        cpu: Option<f32>,
        capture: &mut capture::Panel,
    ) -> bool {
        ctx.request_repaint();
        let now = Instant::now();
        let interval = now - std::mem::replace(&mut self.last, now);
        let ids = capture.bench_ids();
        let Some(size) = capture.bench_shown().filter(|_| ids.len() >= 3) else {
            if self.started.is_none() {
                return false;
            }
            self.steps.push(interval, cpu);
            return false;
        };
        self.frames += 1;
        if self.frames < WARMUP {
            return false;
        }
        let started = *self.started.get_or_insert_with(|| {
            self.image = json!({"width": size.0, "height": size.1, "exposures": ids.len()});
            now
        });
        let elapsed = now - started;
        if elapsed < PAN {
            self.pan.push(interval, cpu);
            let angle = elapsed.as_secs_f32();
            *capture.bench_view() = View {
                zoom: 2.0 + angle.sin(),
                pan: egui::vec2(angle.cos(), angle.sin()) * 200.0,
            };
            return false;
        }
        self.steps.push(interval, cpu);
        if self.stepped > 0
            && capture.shown_image() == Some(ids[self.stepped % ids.len()])
            && let Some(changed) = self.changed.take()
        {
            self.load_ms.push((now - changed).as_secs_f32() * 1000.0);
        }
        if now < self.next_step || self.changed.is_some() {
            return false;
        }
        if self.stepped == STEPS {
            return self.finish(ctx);
        }
        self.stepped += 1;
        self.next_step = now + STEP;
        self.changed = Some(now);
        capture.bench_choose(ids[self.stepped % ids.len()]);
        false
    }

    fn finish(&self, ctx: &egui::Context) -> bool {
        let first = ctx.content_rect().size() * ctx.pixels_per_point();
        let report = json!({
            "window": {"width": first.x, "height": first.y},
            "image": self.image,
            "panAndZoom": self.pan.report(),
            "stepping": self.steps.report(),
            "imageChangeMs": self.load_ms,
        });
        if let Err(error) = std::fs::write(&self.report, format!("{report:#}\n")) {
            eprintln!("{}: {error}", self.report.display());
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        true
    }
}
