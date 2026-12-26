// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Preview time and read-only telescope tracking.
use super::{
    App, Button, Duration, Frame, Instant, Language, Panel, Point, Projection, Reply, Update, Uuid,
    data, egui, theme,
};
use ferrosky_atlas::landscape::Horizon;
use jiff::{Timestamp, civil::DateTime, tz::TimeZone};

pub(super) struct Options {
    pub flip: bool,
    pub horizontal: bool,
    show_field: bool,
}

pub(super) struct Navigation {
    pub options: Options,
    pub at: Timestamp,
    pub live: bool,
    pub follow: bool,
    pub mount: Option<Point>,
    pub pending: Option<Uuid>,

    angle: f64,
    draft: String,
    invalid: Option<&'static str>,
    pub playing: bool,
    rate: u32,
    tick: Instant,
    poll: Instant,
    received: Instant,
    refresh: Instant,
    /// The view the alignment was made for.
    aligned: Option<(Point, bool)>,
}

/// Date and time as they are written, in the time zone of this computer.
const WRITTEN: &str = "%d.%m.%Y %H:%M";

/// A held map turns by less than this before it is aligned again. Following the sky every second
/// shifts labels and stars by fractions of a pixel, which reads as a trembling picture.
const HOLD_DEG: f64 = 0.1;

fn stamp(at: Timestamp) -> String {
    at.to_zoned_datetime(TimeZone::system())
        .strftime(WRITTEN)
        .to_string()
}

fn written(text: &str) -> Option<Timestamp> {
    DateTime::strptime(WRITTEN, text.trim())
        .ok()?
        .to_zoned_datetime(TimeZone::system())
        .ok()
        .map(|zoned| zoned.timestamp())
}

impl Default for Navigation {
    fn default() -> Self {
        let at = Timestamp::now();
        let now = Instant::now();
        Self {
            at,
            live: true,
            follow: false,
            mount: None,
            pending: None,
            options: Options {
                flip: false,
                horizontal: true,
                show_field: true,
            },
            angle: 0.,
            draft: stamp(at),
            invalid: None,
            playing: false,
            rate: 600,
            tick: now,
            poll: now,
            received: now,
            refresh: now,
            aligned: None,
        }
    }
}
impl Navigation {
    /// The time the map shows.
    pub(super) fn shown(&self) -> String {
        stamp(self.at)
    }
    /// Write the shown time into the text field.
    pub(super) fn refresh_draft(&mut self) {
        self.draft = stamp(self.at);
        self.invalid = None;
    }
}
impl App {
    pub(super) fn poll_mount(&mut self, ctx: &egui::Context) {
        let connected = self.usable()
            && self
                .snapshot
                .as_ref()
                .is_some_and(|s| s.devices.mount.connected);
        let nav = &mut self.atlas.nav;
        if !connected {
            nav.pending = None;
            nav.mount = None;
            nav.follow = false;
            return;
        }
        let interval = Duration::from_secs(1);
        ctx.request_repaint_after(interval);
        if nav.received.elapsed() > interval * 3 {
            nav.mount = None;
            nav.follow = false;
        }
        if nav.pending.is_some() || nav.poll > Instant::now() {
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        let id = Uuid::now_v7();
        nav.pending = Some(id);
        nav.poll = Instant::now() + interval;
        self.dispatch(ctx, async move {
            let mount = tokio::time::timeout(interval * 2, client.mount_state())
                .await
                .ok()
                .and_then(Result::ok)
                .filter(|m| m.connected)
                .and_then(|m| m.status)
                .and_then(|s| s.coordinates_j2000)
                .as_ref()
                .map(data::point);
            Update::Atlas(Box::new(Reply::Mount(id, mount)))
        });
    }
}
impl Panel {
    pub(super) fn receive_mount(&mut self, point: Option<Point>) {
        self.nav.pending = None;
        self.nav.received = Instant::now();
        self.nav.mount = point;
        if point.is_none() {
            self.nav.follow = false;
        }
        if self.nav.follow {
            self.locate();
        }
    }
    fn reposition(&mut self, point: Point) {
        if self.view.center != point {
            self.view.center = point;
            self.plan.clear();
            self.plan.name.clear();
        }
    }
    fn locate(&mut self) {
        if let Some(p) = self.nav.mount {
            self.reposition(p);
        }
    }
    pub(super) fn sensor(&self) -> Option<Frame> {
        if self.nav.options.show_field
            && let (Some(center), Some(field)) = (self.nav.mount, self.sky.field)
        {
            return Some(Frame {
                center,
                degrees: [field.width_deg, field.height_deg],
                rotation: self.nav.angle,
            });
        }
        None
    }
    pub(super) fn reproject(&mut self, keep_direction: bool) {
        let Some((site, points)) = &self.sky.site else {
            return;
        };
        let new = Horizon::new(site, self.nav.at, points.clone());
        if keep_direction
            && self.nav.options.horizontal
            && !self.nav.follow
            && let (Some(h), Some(next)) = (&self.sky.horizon, &new)
        {
            let [az, alt] = h.horizontal(self.view.center);
            self.reposition(next.direction(az, alt));
        }
        self.sky.horizon = new;
    }
    pub(super) fn orient(&mut self) {
        let rotation = if self.nav.options.horizontal
            && let Some((site, _)) = &self.sky.site
        {
            Projection::align(self.view, site, self.nav.at).map_or(0., |v| v.rotation)
        } else {
            0.
        };
        let key = Some((self.view.center, self.nav.options.horizontal));
        let turn = (rotation - self.view.rotation + 180.).rem_euclid(360.) - 180.;
        if !self.nav.live || self.nav.aligned != key || turn.abs() >= HOLD_DEG {
            self.view.rotation = rotation;
            self.nav.aligned = key;
        }
        self.view.mirror = !self.nav.options.flip;
    }
    /// Back to the present.
    pub(super) fn nav_now(&mut self) {
        self.change_time(Timestamp::now(), true);
    }
    fn change_time(&mut self, at: Timestamp, live: bool) {
        self.nav.invalid = None;
        self.nav.at = at;
        self.nav.live = live;
        self.nav.playing = false;
        self.nav.tick = Instant::now();
        self.nav.draft = stamp(at);
        self.reproject(true);
        self.next = Instant::now();
    }
    pub(super) fn advance(&mut self, ctx: &egui::Context) {
        let elapsed = self.nav.tick.elapsed();
        if self.nav.live {
            ctx.request_repaint_after(Duration::from_secs(1));
            if elapsed >= Duration::from_secs(1) {
                self.nav.at = Timestamp::now();
                self.nav.tick = Instant::now();
                self.reproject(false);
            }
        } else if self.nav.playing {
            let step = Duration::from_millis(100);
            ctx.request_repaint_after(step);
            if elapsed >= step {
                let Ok(at) = self.nav.at.checked_add(elapsed * self.nav.rate) else {
                    self.nav.playing = false;
                    return;
                };
                self.nav.at = at;
                self.nav.tick = Instant::now();
                self.reproject(true);
                if self.nav.refresh.elapsed() >= Duration::from_secs(1) {
                    self.nav.refresh = Instant::now();
                    self.next = Instant::now();
                }
            }
        }
    }
    pub(super) fn clock_controls(&mut self, ui: &mut egui::Ui, lang: Language) {
        ui.strong(lang.t("atlas-time"));
        ui.label(lang.t("atlas-clock-hint"));
        ui.horizontal_wrapped(|ui| {
            for (hours, label) in [(-24, "-24 h"), (-1, "-1 h"), (1, "+1 h"), (24, "+24 h")] {
                if ui.add(Button::secondary(label)).clicked()
                    && let Ok(at) = self
                        .nav
                        .at
                        .checked_add(jiff::SignedDuration::from_hours(hours))
                {
                    self.change_time(at, false);
                }
            }
        });
        let edit =
            theme::components::Field::new(lang.t("atlas-clock")).text(ui, &mut self.nav.draft);
        let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        ui.horizontal_wrapped(|ui| {
            if ui.add(Button::primary(lang.t("atlas-apply"))).clicked() || enter {
                if let Some(at) = written(&self.nav.draft) {
                    self.change_time(at, false);
                } else {
                    self.nav.invalid = Some("atlas-invalid");
                }
            }
            if ui
                .add_enabled(
                    !self.nav.live,
                    Button::secondary(lang.t("atlas-back-to-now")),
                )
                .clicked()
            {
                self.nav_now();
            }
        });
        if let Some(error) = self.nav.invalid {
            super::status_text(ui, super::Severity::Danger, lang.t(error));
        }
        ui.horizontal_wrapped(|ui| {
            if ui
                .add(Button::secondary(lang.t(
                    if self.nav.playing || self.nav.live {
                        "atlas-pause"
                    } else {
                        "atlas-play"
                    },
                )))
                .clicked()
            {
                let play = !self.nav.playing && !self.nav.live;
                self.change_time(self.nav.at, false);
                self.nav.playing = play;
            }
            for rate in [1, 60, 600] {
                if ui
                    .selectable_label(
                        self.nav.playing && self.nav.rate == rate,
                        format!("{rate}x"),
                    )
                    .clicked()
                {
                    self.nav.rate = rate;
                    self.nav.tick = Instant::now();
                    self.nav.live = false;
                    self.nav.playing = true;
                }
            }
        });
    }
    pub(super) fn bearings(&mut self, ui: &mut egui::Ui, lang: Language) {
        if self.sky.horizon.is_none() {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(lang.t("atlas-look"));
            for (key, az) in [
                ("atlas-north", 0.),
                ("atlas-east", 90.),
                ("atlas-south", 180.),
                ("atlas-west", 270.),
            ] {
                if ui.add(Button::secondary(lang.t(key))).clicked()
                    && let Some(h) = &self.sky.horizon
                {
                    self.nav.follow = false;
                    self.nav.options.horizontal = true;
                    self.ground = true;
                    self.view.fov = 110.;
                    self.reposition(h.direction(az, 5.));
                }
            }
        });
    }
    /// Where the telescope points and what its camera sees.
    pub(super) fn telescope(&mut self, ui: &mut egui::Ui, lang: Language) {
        ui.strong(lang.t("atlas-telescope"));
        if let Some(p) = self.nav.mount {
            ui.label(format!(
                "RA {}, Dec {}",
                crate::sequence::format_ra(p.ra_deg),
                crate::sequence::format_dec(p.dec_deg)
            ));
        } else {
            ui.weak(lang.t("atlas-no-mount"));
        }
        let ready = self.nav.mount.is_some();
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(ready, Button::secondary(lang.t("atlas-locate")))
                .clicked()
            {
                self.locate();
            }
            let follow = if self.nav.follow {
                "atlas-unfollow"
            } else {
                "atlas-follow"
            };
            if ui
                .add_enabled(
                    ready,
                    Button::secondary(lang.t(follow)).active(self.nav.follow),
                )
                .clicked()
            {
                self.nav.follow = !self.nav.follow;
                if self.nav.follow {
                    self.locate();
                }
            }
        });
        let Some(field) = self.sky.field else {
            ui.weak(lang.t("atlas-field-missing"));
            return;
        };
        ui.add(theme::components::Check::new(
            &mut self.nav.options.show_field,
            lang.t("atlas-footprint"),
        ));
        theme::components::Field::new(lang.t("atlas-pa")).number(
            ui,
            &mut self.nav.angle,
            0.0..=360.0,
            Some("°"),
        );
        if ui
            .add_enabled(ready, Button::secondary(lang.t("atlas-fit")))
            .clicked()
        {
            self.locate();
            self.nav.options.show_field = true;
            let [w, h] = self.view.canvas;
            self.view.fov = (field.diagonal_deg * 1.25 * (f64::from(w) / f64::from(h)).max(1.))
                .clamp(0.05, 150.);
        }
        ui.small(lang.t("atlas-legend"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrosky_core::{coords::Site, units::Angle};

    #[test]
    fn preview_locks_horizon_or_equator_and_follow_uses_live_coordinates() {
        let mut p = Panel::default();
        p.sky.site = Some((
            Site {
                latitude: Angle::from_deg(48.),
                longitude: Angle::from_deg(10.),
                elevation_m: 200.,
            },
            vec![],
        ));
        let at = "2026-12-18T21:00:00Z".parse().unwrap();
        p.change_time(at, false);
        let before = p.view.center;
        let direction = p.sky.horizon.as_ref().unwrap().horizontal(before);
        p.change_time("2026-12-18T22:00:00Z".parse().unwrap(), false);
        assert!((before.ra_deg - p.view.center.ra_deg).abs() > 14.);
        let after = p.sky.horizon.as_ref().unwrap().horizontal(p.view.center);
        for i in 0..2 {
            assert!((direction[i] - after[i]).abs() < 1e-6);
        }
        p.nav.options.horizontal = false;
        let center = p.view.center;
        p.change_time(at, false);
        assert_eq!(center, p.view.center);
        p.nav.options.horizontal = true;
        p.nav.follow = true;
        p.receive_mount(Some(before));
        p.change_time(Timestamp::now(), true);
        assert_eq!(p.view.center, before);
        p.receive_mount(Some(center));
        assert_eq!(p.view.center, center);
        p.receive_mount(None);
        assert!(!p.nav.follow && p.nav.mount.is_none());
        p.receive_mount(Some(before));
        assert_eq!(p.view.center, center);
    }
}
