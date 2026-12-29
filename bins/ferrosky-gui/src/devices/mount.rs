// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Position, the direction pad, tracking and parking controls for the mount.

use super::dpad::{self, DEFAULT_PRESET, Jog, PRESETS, Pad, Preset};
use super::{device_card, finish_within, mount_tilt};
use crate::i18n::tr;
use crate::shell::jobs_panel::job_label;
use crate::theme::components::{
    Banner, Button, Dialog, DialogSize, Field, Readout, Severity, dialog_actions, status_text,
};
use crate::ui_preferences::Language;
use eframe::egui;
use ferrosky_client::Client;
use ferrosky_proto::mount_tilt::{MountTiltRequest, MountTiltState, MountTiltUpdate};
use ferrosky_proto::{
    CaptureCamera, CaptureSolveRequest, EpochDto, LiveViewRequest, MountCapabilitiesDto,
    MountStateDto, MountStatusDto, MountTimeAndSiteRequest, PulseDirectionDto, PulseRequest,
    SiteSyncRequest, SiteSyncSource, TrackingModeDto, TrackingOffsetDto, TrackingRequest,
};
use std::time::Duration;

const JOG_DURATION_S: f64 = 0.5;
/// Exposure of the picture that tells a mount where it points.
const SYNC_EXPOSURE_S: f64 = 5.0;
/// Axis rate assumed when a mount reports none, degrees per second.
const FALLBACK_MAX_DEG_S: f64 = 4.0;
const MOVE_TIMEOUT: Duration = Duration::from_secs(600);
/// The largest rate the daemon takes, arcseconds per hour.
const MAX_COMET_RATE: f64 = 1800.0 * 3600.0;

/// A command issued from the mount card.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Request {
    /// Park at the mount's stored park position.
    Park,
    /// Unpark the mount.
    Unpark,
    /// Move to the mount's home position.
    Home,
    /// Set a tracking mode, including stopped.
    Track(TrackingModeDto),
    /// Track a comet or asteroid at this rate on top of sidereal; zeros stop it.
    TrackingOffset(TrackingOffsetDto),
    /// Nudge the mount once using a bounded guiding pulse (mounts without axis motion).
    Jog(PulseDirectionDto),
    /// Send the time and the site to the mount.
    TimeAndSite { time: bool, site: bool },
    /// Take the mount's site into the profile.
    SiteFromMount,
    /// Take a picture, solve it and tell the mount where it points.
    SolveAndSync,
    /// Measure how the base leans, clockwise between two azimuths.
    MeasureTilt {
        from_deg: f64,
        to_deg: f64,
        exposure_s: f64,
    },
    /// Correct the measured tilt or not.
    TiltCompensation(bool),
    /// Stop slews and axis motion.
    Stop,
}

impl Request {
    /// Dispatch the command and wait for any park or home job to finish.
    #[allow(clippy::too_many_lines, reason = "one arm per request kind")]
    pub(crate) async fn execute(self, client: &Client) -> Result<(), String> {
        let job = match self {
            Self::Park => client.mount_park().await,
            Self::Home => client.mount_home().await,
            Self::Unpark => {
                return client
                    .mount_unpark()
                    .await
                    .map(|_| ())
                    .map_err(|error| crate::i18n::client_error_text(&error));
            }
            Self::Track(mode) => {
                return client
                    .mount_tracking(&TrackingRequest { mode })
                    .await
                    .map(|_| ())
                    .map_err(|error| crate::i18n::client_error_text(&error));
            }
            Self::TrackingOffset(offset) => {
                return client
                    .mount_tracking_offset(&offset)
                    .await
                    .map(|_| ())
                    .map_err(|error| crate::i18n::client_error_text(&error));
            }
            Self::MeasureTilt {
                from_deg,
                to_deg,
                exposure_s,
            } => {
                client
                    .observatory_mount_tilt(
                        &MountTiltRequest {
                            capture: LiveViewRequest {
                                camera: CaptureCamera::Camera,
                                exposure_s,
                                binning: None,
                                subframe: None,
                            },
                            points: None,
                            azimuth_from_deg: Some(from_deg),
                            azimuth_to_deg: Some(to_deg),
                            compensate: None,
                        },
                        None,
                    )
                    .await
            }
            Self::TiltCompensation(compensate) => {
                return client
                    .set_mount_tilt(&MountTiltUpdate { compensate })
                    .await
                    .map(|_| ())
                    .map_err(|error| crate::i18n::client_error_text(&error));
            }
            Self::SiteFromMount => {
                client
                    .sync_site(
                        &SiteSyncRequest {
                            source: SiteSyncSource::Mount,
                            latitude_deg: None,
                            longitude_deg: None,
                            elevation_m: None,
                            timeout_s: None,
                            planetarium: None,
                            // The notice named the distance; pressing its button confirms it.
                            confirm: true,
                        },
                        None,
                    )
                    .await
            }
            Self::TimeAndSite { time, site } => {
                return client
                    .mount_time_and_site(&MountTimeAndSiteRequest { time, site })
                    .await
                    .map(|_| ())
                    .map_err(|error| crate::i18n::client_error_text(&error));
            }
            Self::SolveAndSync => {
                client
                    .observatory_solve_and_sync(
                        &CaptureSolveRequest {
                            capture: LiveViewRequest {
                                camera: CaptureCamera::Camera,
                                exposure_s: SYNC_EXPOSURE_S,
                                binning: None,
                                subframe: None,
                            },
                        },
                        None,
                    )
                    .await
            }
            Self::Stop => {
                return client
                    .mount_stop()
                    .await
                    .map(|_| ())
                    .map_err(|error| crate::i18n::client_error_text(&error));
            }
            Self::Jog(direction) => {
                return client
                    .mount_pulse(&PulseRequest {
                        direction,
                        duration_s: JOG_DURATION_S,
                    })
                    .await
                    .map(|_| ())
                    .map_err(|error| crate::i18n::client_error_text(&error));
            }
        }
        .map_err(|error| crate::i18n::client_error_text(&error))?;
        finish_within(client, job, MOVE_TIMEOUT).await
    }
}

/// Why the arrows cannot move the mount right now, besides it being parked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Block {
    /// A job holds the mount: its kind.
    Job(String),
    /// The guider is controlling the mount.
    Guiding,
    /// An exposure or an acquisition run is active.
    Imaging,
}

/// What the page knows about the rest of the rig for this frame.
pub(crate) struct Context {
    /// Manual commands are permitted and none is pending.
    pub(crate) ready: bool,
    /// Why the arrows are off, if something other than the mount state says so.
    pub(crate) block: Option<Block>,
    /// The daemon refused a move a moment ago.
    pub(crate) refused: bool,
    /// The tilt of an alt-azimuth mount; `None` for every other one.
    pub(crate) tilt: Option<MountTiltState>,
}

/// What the mount page did this frame.
#[derive(Default)]
pub(crate) struct Output {
    /// The next command.
    pub(crate) request: Option<Request>,
    /// `mount.jog` messages to send over the socket.
    pub(crate) jogs: Vec<Jog>,
    /// The user chose another rate preset.
    pub(crate) rate: Option<usize>,
}

/// Local mount controls and the pending confirmation for a park operation.
pub(crate) struct Panel {
    selected_tracking: Option<TrackingModeDto>,
    /// Rate of a comet as typed, arcseconds per hour.
    comet_rate: [f64; 2],
    confirm_park: Option<egui::Id>,
    pad: Pad,
    rate: usize,
    refusal: Option<String>,
    tilt: mount_tilt::Panel,
}

impl Default for Panel {
    fn default() -> Self {
        Self {
            selected_tracking: None,
            comet_rate: [0.0; 2],
            confirm_park: None,
            pad: Pad::default(),
            rate: DEFAULT_PRESET,
            refusal: None,
            tilt: mount_tilt::Panel::default(),
        }
    }
}

impl Panel {
    /// Use the stored rate preset.
    /// Remember why the daemon refused the last move (shown while the refusal is).
    pub(crate) fn set_refusal(&mut self, detail: Option<String>) {
        self.refusal = detail;
    }

    pub(crate) fn set_rate(&mut self, rate: usize) {
        self.rate = rate.min(PRESETS.len() - 1);
    }

    /// Whether a direction is held down now.
    pub(crate) fn is_held(&self) -> bool {
        self.pad.is_held()
    }

    /// Stop every held direction: the page is leaving the screen or the mount went away.
    pub(crate) fn release(&mut self) -> Vec<Jog> {
        self.pad.release_all()
    }

    /// Draw the page body and return what the user did.
    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        state: Option<&MountStateDto>,
        language: Language,
        context: &Context,
    ) -> Output {
        let mut can_park = false;
        let mut output = Output::default();
        let mut send = None;
        let Some(inner) = device_card(ui, state, language, |ui, caps, status| {
            send = notice(ui, status, caps.can_sync, language, context.ready);
            let ready =
                context.ready && ui.is_enabled() && !status.slewing && !status.pulse_guiding;
            can_park = ready && caps.can_park && !status.at_park;
            // With too little room the pad comes first and the readouts below it: the hand
            // needs the live control where the eye lands.
            let t = crate::theme::tokens(ui.ctx());
            let room = ui.clip_rect().bottom() - ui.cursor().top();
            let needed = 4.0 * t.size.dpad_cell + 2.0 * t.space.stack + 3.0 * t.size.control_height;
            if room < needed {
                let output = self.body(ui, caps, status, language, context, ready);
                ui.add_space(t.space.stack);
                position(ui, status, language);
                output
            } else {
                position(ui, status, language);
                self.body(ui, caps, status, language, context, ready)
            }
        }) else {
            output.jogs = self.pad.release_all();
            return output;
        };
        output = inner;
        output.request = output.request.or(send);
        if !can_park {
            self.confirm_park = None;
        }
        if let Some(trigger) = self.confirm_park
            && self.park_dialog(ui.ctx(), language, trigger)
        {
            output.request = Some(Request::Park);
        }
        output
    }

    fn body(
        &mut self,
        ui: &mut egui::Ui,
        caps: &MountCapabilitiesDto,
        status: &MountStatusDto,
        language: Language,
        context: &Context,
        ready: bool,
    ) -> Output {
        let mut output = Output::default();
        let can_move = ready && !status.at_park && self.confirm_park.is_none();
        let axis = caps.can_move_primary_axis && caps.can_move_secondary_axis;
        if axis || caps.can_pulse_guide {
            self.pad_section(
                ui,
                caps,
                status,
                language,
                context,
                can_move,
                axis,
                &mut output,
            );
        }
        let actions = self.controls(ui, caps, status, language, ready);
        output.request = output.request.or(actions);
        if caps.can_set_tracking {
            let tracking = self.tracking(ui, caps, status, language, can_move);
            output.request = output.request.or(tracking);
        }
        if caps.can_set_tracking_offset {
            let comet = self.comet(ui, status, language, can_move);
            output.request = output.request.or(comet);
        }
        if let Some(tilt) = &context.tilt {
            let azimuth = status.pointing_known.then_some(status.az_deg).flatten();
            let asked = self.tilt.show(
                ui,
                tilt,
                azimuth,
                language,
                can_move && context.block.is_none(),
            );
            output.request = output.request.or(asked);
        }
        output
    }

    #[allow(clippy::too_many_arguments, reason = "one frame of the pad section")]
    fn pad_section(
        &mut self,
        ui: &mut egui::Ui,
        caps: &MountCapabilitiesDto,
        status: &MountStatusDto,
        language: Language,
        context: &Context,
        can_move: bool,
        axis: bool,
        output: &mut Output,
    ) {
        let max = max_rate(caps);
        let presets: Vec<usize> = (0..PRESETS.len())
            .filter(|index| PRESETS[*index].available(max))
            .collect();
        if !presets.contains(&self.rate) {
            self.rate = presets
                .iter()
                .copied()
                .filter(|index| *index < self.rate)
                .max()
                .or_else(|| presets.first().copied())
                .unwrap_or(DEFAULT_PRESET);
        }
        let rate_label = preset_label(PRESETS[self.rate], language);
        let reason = reason(status, context, language);
        let view = dpad::View {
            arrows_enabled: can_move && context.block.is_none(),
            stop_enabled: ui.is_enabled(),
            rate_deg_s: if axis {
                PRESETS[self.rate].rate_deg_s(max)
            } else {
                // A pulse moves at the guide rate; the rate row is hidden.
                0.001
            },
            rate_label,
            presets: presets.clone(),
        };
        ui.add_space(crate::theme::tokens(ui.ctx()).space.inline);
        let pad = dpad::show(&mut self.pad, ui, &view, language);
        if axis {
            output.jogs = pad.jogs;
        } else if let Some(jog) = pad.jogs.iter().find(|jog| jog.rate_deg_s > 0.0) {
            output.request = Some(Request::Jog(jog.direction));
        }
        if pad.stop {
            output.jogs.push(Jog {
                direction: PulseDirectionDto::North,
                rate_deg_s: 0.0,
            });
            output.jogs.push(Jog {
                direction: PulseDirectionDto::East,
                rate_deg_s: 0.0,
            });
            output.request = Some(Request::Stop);
        }
        if let Some(preset) = pad.preset {
            self.rate = preset;
            output.rate = Some(preset);
        }
        if axis {
            ui.horizontal_wrapped(|ui| {
                ui.label(language.t("devices-rate"));
                for index in &presets {
                    let label = preset_label(PRESETS[*index], language);
                    let response = ui.add(
                        Button::secondary(label)
                            .active(*index == self.rate)
                            .min_width(crate::theme::tokens(ui.ctx()).size.hit_min),
                    );
                    if response.clicked() && *index != self.rate {
                        self.rate = *index;
                        output.rate = Some(*index);
                    }
                }
            });
        } else {
            ui.label(language.t("devices-pulse-only-note"));
        }
        if status.at_park {
            Banner::new(Severity::Warning, language.t("devices-mount-parked-notice")).show(ui);
        } else if let Some(reason) = reason {
            status_text(ui, Severity::Warning, reason);
        }
        if context.refused {
            status_text(
                ui,
                Severity::Danger,
                self.refusal
                    .as_deref()
                    .unwrap_or_else(|| language.t("devices-jog-refused")),
            );
        }
    }

    fn controls(
        &mut self,
        ui: &mut egui::Ui,
        caps: &MountCapabilitiesDto,
        status: &MountStatusDto,
        language: Language,
        enabled: bool,
    ) -> Option<Request> {
        ui.horizontal_wrapped(|ui| {
            let mut action = None;
            if status.at_park {
                if ui
                    .add_enabled(
                        enabled && caps.can_unpark,
                        Button::primary(language.t("devices-unpark-mount")),
                    )
                    .clicked()
                {
                    action = Some(Request::Unpark);
                }
            } else {
                let park = ui.add_enabled(
                    enabled && caps.can_park,
                    Button::secondary(language.t("devices-park-mount")),
                );
                if park.clicked() {
                    self.confirm_park = Some(park.id);
                }
            }
            if ui
                .add_enabled(
                    enabled && !status.at_park && !status.at_home && caps.can_find_home,
                    Button::secondary(language.t("devices-find-home")),
                )
                .clicked()
            {
                action = Some(Request::Home);
            }
            action
        })
        .inner
    }

    fn tracking(
        &mut self,
        ui: &mut egui::Ui,
        caps: &MountCapabilitiesDto,
        status: &MountStatusDto,
        language: Language,
        enabled: bool,
    ) -> Option<Request> {
        let modes: Vec<_> = caps
            .tracking_modes
            .iter()
            .copied()
            .filter(|mode| *mode != TrackingModeDto::Stopped)
            .map(|mode| (mode, tracking_label(mode, language)))
            .collect();
        let supported =
            |mode: &TrackingModeDto| modes.iter().any(|(candidate, _)| mode == candidate);
        let current = Some(status.tracking_mode).filter(supported);
        let live_mode = current.filter(|_| status.tracking);
        let mut selected = live_mode
            .or(self.selected_tracking.filter(supported))
            .or(current)
            .or_else(|| modes.first().map(|(mode, _)| *mode))?;
        let previous = selected;
        if modes.len() > 1 {
            Field::new(language.t("devices-tracking-mode"))
                .read_only(!enabled)
                .choice(ui, &mut selected, &modes);
        }
        self.selected_tracking = Some(selected);
        let label = if status.tracking {
            language.t("devices-stop-tracking")
        } else {
            language.t("devices-start-tracking")
        };
        if ui.add_enabled(enabled, Button::secondary(label)).clicked() {
            return Some(Request::Track(if status.tracking {
                TrackingModeDto::Stopped
            } else {
                selected
            }));
        }
        (enabled && status.tracking && previous != selected).then_some(Request::Track(selected))
    }

    /// The rate of a comet or asteroid on top of sidereal tracking.
    fn comet(
        &mut self,
        ui: &mut egui::Ui,
        status: &MountStatusDto,
        language: Language,
        enabled: bool,
    ) -> Option<Request> {
        ui.add_space(crate::theme::tokens(ui.ctx()).space.inline);
        ui.strong(language.t("devices-comet"));
        if let Some(offset) = status.tracking_offset {
            ui.label(tr!(
                language,
                "devices-comet-active",
                ra = language.decimal(offset.ra_arcsec_per_s * 3600.0, 1),
                dec = language.decimal(offset.dec_arcsec_per_s * 3600.0, 1)
            ));
        }
        let unit = Some(language.t("devices-comet-unit"));
        let range = -MAX_COMET_RATE..=MAX_COMET_RATE;
        let [ra, dec] = &mut self.comet_rate;
        Field::new(language.t("devices-comet-ra"))
            .help(language.t("devices-comet-help"))
            .read_only(!enabled)
            .number(ui, ra, range.clone(), unit);
        Field::new(language.t("devices-comet-dec"))
            .read_only(!enabled)
            .number(ui, dec, range, unit);
        let per_second = TrackingOffsetDto {
            ra_arcsec_per_s: *ra / 3600.0,
            dec_arcsec_per_s: *dec / 3600.0,
        };
        ui.horizontal_wrapped(|ui| {
            let typed = self.comet_rate.iter().any(|rate| *rate != 0.0);
            let mut request = None;
            if ui
                .add_enabled(
                    enabled && typed,
                    Button::secondary(language.t("devices-comet-set")),
                )
                .clicked()
            {
                request = Some(Request::TrackingOffset(per_second));
            }
            if status.tracking_offset.is_some()
                && ui
                    .add_enabled(enabled, Button::secondary(language.t("devices-comet-stop")))
                    .clicked()
            {
                request = Some(Request::TrackingOffset(TrackingOffsetDto {
                    ra_arcsec_per_s: 0.0,
                    dec_arcsec_per_s: 0.0,
                }));
            }
            request
        })
        .inner
    }

    fn park_dialog(&mut self, ctx: &egui::Context, language: Language, trigger: egui::Id) -> bool {
        let dialog = Dialog::new(
            "rig-mount-park",
            DialogSize::Small,
            language.t("devices-park-mount-question"),
        )
        .show(ctx, |ui, first_frame| {
            ui.label(language.t("devices-park-mount-detail"));
            dialog_actions(
                ui,
                Button::primary(language.t("devices-park-mount")),
                Button::secondary(language.t("devices-keep-position")),
                first_frame,
            )
        });
        let parked = dialog.inner.commit.clicked();
        if parked || dialog.inner.safe.clicked() || dialog.close_requested {
            self.confirm_park = None;
            if !parked {
                ctx.memory_mut(|memory| memory.request_focus(trigger));
            }
            ctx.request_repaint();
        }
        parked
    }
}

/// Mount clock and daemon clock may differ this much before the page says so.
const CLOCK_LIMIT_S: f64 = 60.0;
/// The same for the two sites.
const SITE_LIMIT_KM: f64 = 1.0;

/// Say what the mount still needs before it can find anything, and offer to send it.
fn notice(
    ui: &mut egui::Ui,
    status: &MountStatusDto,
    can_sync: bool,
    language: Language,
    ready: bool,
) -> Option<Request> {
    let show = |ui: &mut egui::Ui, text: &str, action: &str, other: Option<&str>| {
        let mut banner = Banner::new(Severity::Warning, text).action(action);
        if let Some(other) = other {
            banner = banner.dismiss(other);
        }
        let answer = ui.add_enabled_ui(ready, |ui| banner.show(ui)).inner;
        (answer.action, answer.dismissed)
    };
    if !status.pointing_known && (status.utc.is_none() || status.site.is_none()) {
        let text = language.t("devices-mount-needs-time-and-site");
        let send = language.t("devices-mount-send-time-and-site");
        return show(ui, text, send, None)
            .0
            .then_some(Request::TimeAndSite {
                time: true,
                site: true,
            });
    }
    if status
        .clock_offset_s
        .is_some_and(|offset| offset.abs() > CLOCK_LIMIT_S)
    {
        let text = language.t("devices-mount-wrong-clock");
        let send = language.t("devices-mount-send-time");
        return show(ui, text, send, None)
            .0
            .then_some(Request::TimeAndSite {
                time: true,
                site: false,
            });
    }
    if let Some(km) = status.site_offset_km.filter(|km| *km > SITE_LIMIT_KM) {
        let text = tr!(
            language,
            "devices-mount-wrong-site",
            km = language.decimal(km, 0)
        );
        let send = language.t("devices-mount-send-site");
        let take = language.t("devices-mount-take-site");
        return match show(ui, &text, send, Some(take)) {
            (true, _) => Some(Request::TimeAndSite {
                time: false,
                site: true,
            }),
            (_, true) => Some(Request::SiteFromMount),
            _ => None,
        };
    }
    if !status.pointing_known && can_sync {
        let text = language.t("devices-mount-unknown-position");
        let sync = language.t("devices-mount-solve-and-sync");
        return show(ui, text, sync, None)
            .0
            .then_some(Request::SolveAndSync);
    }
    if !status.pointing_known {
        let text = language.t("devices-mount-unknown-no-sync");
        Banner::new(Severity::Warning, text).show(ui);
    }
    None
}

fn position(ui: &mut egui::Ui, status: &MountStatusDto, language: Language) {
    let activity = if status.slewing {
        language.t("devices-slewing")
    } else if status.at_park {
        language.t("devices-parked")
    } else if status.pulse_guiding {
        language.t("devices-guide-pulse-active")
    } else if status.tracking {
        language.t("devices-tracking")
    } else if status.at_home {
        language.t("devices-at-home-position")
    } else {
        language.t("devices-stationary")
    };
    let coordinates = status
        .coordinates_j2000
        .as_ref()
        .unwrap_or(&status.coordinates);
    let epoch = match coordinates.epoch {
        EpochDto::J2000 => "J2000",
        EpochDto::Jnow => "JNow",
    };
    ui.label(activity);
    if !status.pointing_known {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = crate::theme::tokens(ui.ctx()).space.section;
        // Hours, minutes, seconds and degrees, minutes, seconds like Targets and the sequence;
        // the decimal degrees stay in the hover text.
        let ra = crate::sequence::format_ra(coordinates.ra_deg);
        let dec = crate::sequence::format_dec(coordinates.dec_deg);
        ui.add(Readout::new(language.t("devices-right-ascension"), &ra).note(epoch))
            .on_hover_text(format!("{}°", language.decimal(coordinates.ra_deg, 4)));
        ui.add(Readout::new(language.t("devices-declination"), &dec))
            .on_hover_text(format!("{}°", language.signed(coordinates.dec_deg, 4)));
    });
}

/// The fastest axis rate the mount reports, in degrees per second.
fn max_rate(caps: &MountCapabilitiesDto) -> f64 {
    let max = caps
        .axis_rates_deg_s
        .iter()
        .map(|rate| rate.max_deg_s)
        .filter(|rate| rate.is_finite())
        .fold(0.0, f64::max);
    if max > 0.0 { max } else { FALLBACK_MAX_DEG_S }
}

fn preset_label(preset: Preset, language: Language) -> String {
    match preset {
        Preset::Multiple(n) => tr!(language, "devices-rate-multiple", n = n),
        Preset::Max => language.t("devices-rate-max").to_owned(),
    }
}

/// Why the arrows are off, in words; parking has its own notice.
fn reason(status: &MountStatusDto, context: &Context, language: Language) -> Option<String> {
    if status.at_park {
        return None;
    }
    if status.slewing {
        return Some(tr!(
            language,
            "devices-mount-busy",
            job = language.t("devices-slewing")
        ));
    }
    match context.block.as_ref()? {
        Block::Job(kind) => Some(tr!(
            language,
            "devices-mount-busy",
            job = job_label(kind, language)
        )),
        Block::Guiding => Some(language.t("devices-mount-guiding").to_owned()),
        Block::Imaging => Some(language.t("devices-mount-imaging").to_owned()),
    }
}

fn tracking_label(mode: TrackingModeDto, language: Language) -> &'static str {
    match mode {
        TrackingModeDto::Sidereal => language.t("devices-sidereal"),
        TrackingModeDto::Lunar => language.t("devices-lunar"),
        TrackingModeDto::Solar => language.t("devices-solar"),
        TrackingModeDto::King => language.t("devices-king"),
        TrackingModeDto::Stopped => language.t("devices-stopped"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{
        Harness,
        kittest::{NodeT as _, Queryable as _},
    };
    use serde_json::{Value, json};

    /// Draw the notice for a status with `change`, press the button `label` and return the request.
    fn press(change: &Value, label: &str, language: Language) -> Option<Request> {
        let mut status = json!({
            "pointingKnown": true,
            "coordinates": {"raDeg": 10.0, "decDeg": 20.0, "epoch": "jnow"},
            "pierSide": "unknown", "slewing": false, "tracking": false,
            "trackingMode": "stopped", "atPark": false, "atHome": false, "pulseGuiding": false,
            "site": {"latitudeDeg": 48.0, "longitudeDeg": 11.0, "elevationM": 500.0},
            "utc": "2026-12-22T18:00:00Z", "clockOffsetS": 0.4, "siteOffsetKm": 0.2,
        });
        status
            .as_object_mut()
            .unwrap()
            .extend(change.as_object().unwrap().clone());
        let status: MountStatusDto = serde_json::from_value(status).unwrap();
        let mut h = Harness::builder()
            .with_size(egui::vec2(480.0, 300.0))
            .build_ui_state(
                move |ui, sent: &mut Option<Request>| {
                    crate::theme::Theme::default().apply(ui.ctx());
                    if let Some(request) = notice(ui, &status, true, language, true) {
                        *sent = Some(request);
                    }
                },
                None,
            );
        h.run_steps(4);
        if label.is_empty() {
            let said = |node: egui_kittest::Node<'_>| {
                let node = node.accesskit_node();
                node.label().is_some() || node.value().is_some()
            };
            assert!(
                !h.root().children_recursive().any(said),
                "there is nothing to say"
            );
            return None;
        }
        h.get_by_label(label).click();
        h.run_steps(4);
        h.state_mut().take()
    }

    #[test]
    fn a_comet_rate_is_sent_per_second_and_can_be_stopped() {
        let status: MountStatusDto = serde_json::from_value(json!({
            "pointingKnown": true,
            "coordinates": {"raDeg": 10.0, "decDeg": 20.0, "epoch": "jnow"},
            "pierSide": "unknown", "slewing": false, "tracking": true,
            "trackingMode": "sidereal", "atPark": false, "atHome": false, "pulseGuiding": false,
            "trackingOffset": {"raArcsecPerS": 0.01, "decArcsecPerS": -0.02},
        }))
        .unwrap();
        for language in [Language::English, Language::German] {
            let status = status.clone();
            let mut panel = Panel {
                comet_rate: [36.0, -72.0],
                ..Panel::default()
            };
            let mut h = Harness::builder()
                .with_size(egui::vec2(480.0, 500.0))
                .build_ui_state(
                    move |ui, sent: &mut Option<Request>| {
                        crate::theme::Theme::default().apply(ui.ctx());
                        if let Some(request) = panel.comet(ui, &status, language, true) {
                            *sent = Some(request);
                        }
                    },
                    None,
                );
            h.run_steps(4);
            h.get_by_label(language.t("devices-comet-ra"));
            h.get_by_label(language.t("devices-comet-set")).click();
            h.run_steps(4);
            assert_eq!(
                h.state_mut().take(),
                Some(Request::TrackingOffset(TrackingOffsetDto {
                    ra_arcsec_per_s: 0.01,
                    dec_arcsec_per_s: -0.02,
                }))
            );
            h.get_by_label(language.t("devices-comet-stop")).click();
            h.run_steps(4);
            assert_eq!(
                h.state_mut().take(),
                Some(Request::TrackingOffset(TrackingOffsetDto {
                    ra_arcsec_per_s: 0.0,
                    dec_arcsec_per_s: 0.0,
                }))
            );
        }
    }

    #[test]
    fn a_mount_that_cannot_sync_is_not_told_to() {
        let status: MountStatusDto = serde_json::from_value(json!({
            "pointingKnown": false,
            "coordinates": {"raDeg": 0.0, "decDeg": 0.0, "epoch": "jnow"},
            "pierSide": "unknown", "slewing": false, "tracking": false,
            "trackingMode": "stopped", "atPark": false, "atHome": false, "pulseGuiding": false,
            "site": {"latitudeDeg": 48.0, "longitudeDeg": 11.0, "elevationM": 500.0},
            "utc": "2026-12-22T18:00:00Z", "clockOffsetS": 0.4, "siteOffsetKm": 0.2,
        }))
        .unwrap();
        for (can_sync, id) in [
            (true, "devices-mount-unknown-position"),
            (false, "devices-mount-unknown-no-sync"),
        ] {
            let status = status.clone();
            let mut h = Harness::builder()
                .with_size(egui::vec2(480.0, 300.0))
                .build_ui(move |ui| {
                    crate::theme::Theme::default().apply(ui.ctx());
                    assert!(notice(ui, &status, can_sync, Language::English, true).is_none());
                });
            h.run_steps(4);
            assert!(
                h.query_by_label_contains(Language::English.t(id)).is_some(),
                "{id}"
            );
        }
    }

    #[test]
    fn the_page_offers_what_the_mount_needs() {
        for language in [Language::English, Language::German] {
            let l = language;
            assert!(press(&json!({}), "", l).is_none());
            assert!(matches!(
                press(
                    &json!({"pointingKnown": false, "utc": null, "clockOffsetS": null}),
                    l.t("devices-mount-send-time-and-site"),
                    l
                ),
                Some(Request::TimeAndSite {
                    time: true,
                    site: true
                })
            ));
            assert!(matches!(
                press(
                    &json!({"clockOffsetS": -864_000.0}),
                    l.t("devices-mount-send-time"),
                    l
                ),
                Some(Request::TimeAndSite {
                    time: true,
                    site: false
                })
            ));
            let far = json!({"siteOffsetKm": 153.0});
            assert!(matches!(
                press(&far, l.t("devices-mount-send-site"), l),
                Some(Request::TimeAndSite {
                    time: false,
                    site: true
                })
            ));
            assert!(matches!(
                press(&far, l.t("devices-mount-take-site"), l),
                Some(Request::SiteFromMount)
            ));
        }
    }
}
