// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The Group view of the Rig (M11): the group, each peer's link, the active barrier with its
//! phase and per-peer answers, the queue and the holds, plus the status-strip chip and the
//! banner that tells Sequence and Capture why the rig waits.
//!
//! The panel is drawn from the `GET coordination` snapshot and answers with [`Request`]s; the
//! application sends them and refreshes on the `coord.*` events.

use crate::i18n::tr;
use crate::shell::duration_text;
use crate::theme::components::{
    Banner, Button, Card, CardVariant, Chip, Dialog, DialogSize, Severity, Status, dialog_actions,
    status_text,
};
use crate::theme::{self};
use crate::ui_preferences::Language;
use eframe::egui;
use ferrosky_client::Client;
use ferrosky_proto::coord::{
    CoordKind, CoordPeerDto, CoordPhase, CoordRequestDto, CoordinationDto, HoldDto,
    OnLeaderLostDto, PeerAckState, PeerLink,
};
use ferrosky_proto::{InstanceRole, Timestamp, Uuid};
use std::time::Duration;

#[cfg(test)]
mod tests;

/// Phases of a barrier in order, for the stepper.
const STEPS: [CoordPhase; 6] = [
    CoordPhase::Requested,
    CoordPhase::Preparing,
    CoordPhase::Ready,
    CoordPhase::Executing,
    CoordPhase::Settling,
    CoordPhase::Released,
];

/// What the view needs to draw: the daemon answer and the clock.
#[derive(Clone, Copy)]
pub(crate) struct View<'a> {
    /// The last `GET coordination`; `None` before the first answer.
    pub(crate) data: Option<&'a CoordinationDto>,
    /// Name of this instance (from the socket greeting), to tell own holds from others.
    pub(crate) own: Option<&'a str>,
    /// Unix seconds now.
    pub(crate) now_s: i64,
    /// The daemon answers.
    pub(crate) online: bool,
}

/// Something the panel asks the daemon to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Request {
    /// Cancel the request with this id.
    Cancel(Uuid),
    /// Release the hold with this id.
    Release(Uuid),
    /// Open the page that sets up the group.
    Setup,
}

impl Request {
    /// Send the request.
    pub(crate) async fn execute(self, client: &Client) -> Result<(), String> {
        match self {
            Self::Cancel(id) => client.coord_cancel(id).await.map(drop),
            Self::Release(id) => client.coord_release_hold(id).await,
            Self::Setup => Ok(()),
        }
        .map_err(|error| crate::i18n::client_error_text(&error))
    }
}

/// State of the panel between frames.
#[derive(Default)]
pub(crate) struct Panel {
    /// The barrier whose cancellation waits for a confirmation.
    confirm: Option<Uuid>,
}

impl Panel {
    /// Whether a confirmation is open.
    #[cfg(test)]
    pub(crate) fn confirming(&self) -> bool {
        self.confirm.is_some()
    }

    /// Draw the group view in the space left.
    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        view: &View<'_>,
        language: Language,
    ) -> Option<Request> {
        let Some(data) = view
            .data
            .filter(|data| data.role != InstanceRole::Standalone)
        else {
            return empty(ui, view.online, language).then_some(Request::Setup);
        };
        let t = theme::tokens(ui.ctx());
        let mut request = None;
        egui::ScrollArea::vertical()
            .id_salt("group-scroll")
            .min_scrolled_height(0.0)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if summary(ui, data, language) {
                    request = Some(Request::Setup);
                }
                ui.add_space(t.space.stack);
                let columns = if ui.available_width()
                    >= 2.0 * t.size.live_min_width + ui.spacing().item_spacing.x
                {
                    2
                } else {
                    1
                };
                ui.columns(columns, |panes| {
                    let ui = &mut panes[0];
                    if let Some(active) = &data.active {
                        self.barrier(ui, active, data, view, language);
                        // The countdown moves once a second.
                        ui.ctx().request_repaint_after(Duration::from_secs(1));
                    } else {
                        Card::new().fill_width().show(ui, |ui| {
                            ui.label(language.t("group-barrier-idle"));
                        });
                    }
                    ui.add_space(t.space.stack);
                    // Holds with a release button come before the followers; an empty list last.
                    if !data.holds.is_empty() {
                        request = holds(ui, data, view, language).or(request);
                        ui.add_space(t.space.stack);
                    }
                    let ui = &mut panes[columns - 1];
                    peers(ui, data, view, language);
                    if data.holds.is_empty() {
                        ui.add_space(t.space.stack);
                        holds(ui, data, view, language);
                    }
                    ui.add_space(t.space.stack);
                    if let Some(policies) = &data.policies {
                        policies_card(ui, policies, language);
                    }
                });
            });
        request
    }

    /// The cancel confirmation, drawn over the window.
    pub(crate) fn overlay(
        &mut self,
        ctx: &egui::Context,
        view: &View<'_>,
        language: Language,
    ) -> Option<Request> {
        let id = self.confirm?;
        let active = view
            .data
            .and_then(|data| data.active.as_ref())
            .filter(|active| active.id == id);
        let Some(active) = active else {
            // The barrier ended while the question was open.
            self.confirm = None;
            return None;
        };
        let kind = kind_label(active.kind, language);
        let mut answer = None;
        let response = Dialog::new(
            "group-cancel",
            DialogSize::Small,
            language.t("group-confirm-title"),
        )
        .show(ctx, |ui, first| {
            ui.label(tr!(language, "group-confirm-body", kind = kind));
            ui.add_space(theme::space(ui).section);
            let actions = dialog_actions(
                ui,
                Button::danger(language.t("group-confirm-commit")),
                Button::secondary(language.t("group-confirm-keep")),
                first,
            );
            if actions.commit.clicked() {
                answer = Some(true);
            } else if actions.safe.clicked() {
                answer = Some(false);
            }
        });
        if response.close_requested {
            answer = Some(false);
        }
        match answer {
            Some(true) => {
                self.confirm = None;
                Some(Request::Cancel(id))
            }
            Some(false) => {
                self.confirm = None;
                None
            }
            None => None,
        }
    }

    /// The active barrier: kind, who started it, the stepper, the answers and the queue.
    fn barrier(
        &mut self,
        ui: &mut egui::Ui,
        active: &CoordRequestDto,
        data: &CoordinationDto,
        view: &View<'_>,
        language: Language,
    ) {
        let t = theme::tokens(ui.ctx());
        let kind = kind_label(active.kind, language);
        let heading = tr!(language, "group-barrier-title", kind = kind);
        let severity = if active.kind.priority() {
            Severity::Danger
        } else {
            Severity::Warning
        };
        let mut cancel = false;
        Card::new()
            .fill_width()
            .title(&heading)
            .variant(CardVariant::Emphasis(severity))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    cancel = ui
                        .add(
                            Button::secondary(language.t("group-barrier-cancel")).accessible_name(
                                tr!(language, "group-barrier-cancel-named", kind = kind),
                            ),
                        )
                        .clicked();
                    if active.kind.priority() {
                        ui.add(Chip::new(
                            Status::NeedsYou,
                            language.t("group-barrier-priority"),
                        ));
                    }
                    ui.label(tr!(
                        language,
                        "group-barrier-initiator",
                        instance = active.initiator.instance.as_str()
                    ));
                    if !active.merged_with.is_empty() {
                        ui.label(tr!(
                            language,
                            "group-barrier-merged",
                            count = active.merged_with.len()
                        ));
                    }
                });
                ui.add_space(t.space.stack);
                stepper(ui, active.phase, language);
                if let Some(text) = timing(active, view.now_s, language) {
                    ui.add_space(t.space.inline);
                    ui.label(text);
                }
                if let Some(error) = &active.error {
                    status_text(
                        ui,
                        Severity::Danger,
                        tr!(language, "group-barrier-error", error = error.as_str()),
                    );
                }
                if !active.peers.is_empty() {
                    ui.add_space(t.space.stack);
                    ui.label(
                        egui::RichText::new(language.t("group-peers-acks"))
                            .small()
                            .color(t.color.ink_muted),
                    );
                    for peer in &active.peers {
                        ack_row(ui, peer, language);
                    }
                }
                if !data.queued.is_empty() {
                    ui.add_space(t.space.stack);
                    let kinds = data
                        .queued
                        .iter()
                        .map(|queued| kind_label(queued.kind, language))
                        .collect::<Vec<_>>()
                        .join(", ");
                    ui.label(tr!(language, "group-queued", kinds = kinds));
                }
            });
        if cancel {
            self.confirm = Some(active.id);
        }
    }
}

/// The empty state: the instance is not in a group. Returns whether to set one up.
fn empty(ui: &mut egui::Ui, online: bool, language: Language) -> bool {
    if !online {
        Banner::new(Severity::Warning, language.t("group-standalone-offline")).show(ui);
        return false;
    }
    Card::new()
        .fill_width()
        .title(language.t("group-standalone-title"))
        .show(ui, |ui| {
            ui.label(language.t("group-standalone-body"));
            ui.add(Button::secondary(language.t("group-setup-open")))
                .clicked()
        })
        .inner
}

/// Group name, own role and the shared target. Returns whether to change the group.
fn summary(ui: &mut egui::Ui, data: &CoordinationDto, language: Language) -> bool {
    let mut change = false;
    let t = theme::tokens(ui.ctx());
    let name = data
        .group
        .clone()
        .unwrap_or_else(|| language.t("group-name-unnamed").to_owned());
    Card::new().fill_width().show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            pair(ui, language.t("group-label-group"), &name);
            pair(
                ui,
                language.t("group-label-role"),
                role_label(data.role, language),
            );
            if let Some(target) = data.shared_target.as_ref().and_then(|t| t.name.as_deref()) {
                pair(ui, language.t("group-label-target"), target);
            }
            change = ui
                .add(Button::quiet(language.t("group-setup-change")))
                .clicked();
        });
        if data.role == InstanceRole::Follower && data.leader_link == Some(PeerLink::Lost) {
            ui.add_space(t.space.inline);
            let policy = data
                .policies
                .as_ref()
                .map(|policies| policies.on_leader_lost);
            status_text(
                ui,
                Severity::Warning,
                match policy {
                    Some(OnLeaderLostDto::Pause) => language.t("group-leader-lost-pause"),
                    Some(OnLeaderLostDto::Abort) => language.t("group-leader-lost-abort"),
                    Some(OnLeaderLostDto::Continue) | None => {
                        language.t("group-leader-lost-continue")
                    }
                },
            );
        }
    });
    change
}

/// A small muted label with its value after it.
fn pair(ui: &mut egui::Ui, label: &str, value: &str) {
    let t = theme::tokens(ui.ctx());
    ui.label(egui::RichText::new(label).small().color(t.color.ink_muted));
    ui.label(egui::RichText::new(value).strong());
    ui.add_space(t.space.inline);
}

/// The phase stepper: finished steps done, the current one running, the rest idle. A request
/// that ended badly shows its end state instead.
fn stepper(ui: &mut egui::Ui, phase: CoordPhase, language: Language) {
    ui.horizontal_wrapped(|ui| {
        if let Some(current) = STEPS.iter().position(|step| *step == phase) {
            for (index, step) in STEPS.iter().enumerate() {
                let status = match index.cmp(&current) {
                    std::cmp::Ordering::Less => Status::Done,
                    std::cmp::Ordering::Equal => Status::Running,
                    std::cmp::Ordering::Greater => Status::Idle,
                };
                ui.add(Chip::new(status, phase_label(*step, language)));
            }
        } else {
            ui.add(Chip::new(Status::Failed, phase_label(phase, language)));
        }
    });
}

/// The deadline countdown while peers prepare, or how long the action has been running.
fn timing(active: &CoordRequestDto, now_s: i64, language: Language) -> Option<String> {
    match active.phase {
        CoordPhase::Requested | CoordPhase::Preparing => {
            let deadline = active.deadline_at?.0.as_second();
            let left = deadline - now_s;
            Some(if left >= 0 {
                tr!(
                    language,
                    "group-barrier-deadline",
                    time = seconds_text(left)
                )
            } else {
                tr!(
                    language,
                    "group-barrier-overdue",
                    time = seconds_text(-left)
                )
            })
        }
        CoordPhase::Executing | CoordPhase::Settling => {
            let since = active.executing_at?.0.as_second();
            Some(tr!(
                language,
                "group-barrier-executing",
                time = seconds_text((now_s - since).max(0))
            ))
        }
        _ => None,
    }
}

/// One peer's answer to the barrier.
fn ack_row(ui: &mut egui::Ui, peer: &CoordPeerDto, language: Language) {
    ui.horizontal_wrapped(|ui| {
        ui.label(egui::RichText::new(&peer.instance).strong());
        ui.label(role_label(peer.role, language));
        let (status, label) = match peer.state {
            PeerAckState::Pending => (Status::Idle, language.t("group-ack-pending")),
            PeerAckState::Ready => (Status::Done, language.t("group-ack-ready")),
            PeerAckState::Declined => (Status::Failed, language.t("group-ack-declined")),
            PeerAckState::Late => (Status::NeedsYou, language.t("group-ack-late")),
            PeerAckState::Dropped => (Status::Offline, language.t("group-ack-dropped")),
        };
        ui.add(Chip::new(status, label));
        if let Some(detail) = &peer.detail {
            ui.label(detail);
        }
    });
}

/// The leader link of a follower, or the known followers of a leader.
fn peers(ui: &mut egui::Ui, data: &CoordinationDto, view: &View<'_>, language: Language) {
    let t = theme::tokens(ui.ctx());
    if data.role == InstanceRole::Follower {
        Card::new()
            .fill_width()
            .title(language.t("group-leader-section"))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(language.t("group-leader-link"));
                    ui.add(link_chip(data.leader_link, language));
                });
            });
        return;
    }
    Card::new()
        .fill_width()
        .title(language.t("group-peers-section"))
        .show(ui, |ui| {
            if data.peers.is_empty() {
                ui.label(language.t("group-peers-none"));
            }
            for (index, peer) in data.peers.iter().enumerate() {
                if index > 0 {
                    ui.add_space(t.space.inline);
                }
                ui.horizontal_wrapped(|ui| {
                    ui.label(egui::RichText::new(&peer.instance).strong());
                    ui.add(link_chip(Some(peer.link), language));
                    let seen = peer.last_seen_at.map_or_else(
                        || language.t("group-never-seen").to_owned(),
                        |at| {
                            tr!(
                                language,
                                "group-last-seen",
                                time = seconds_text((view.now_s - at.0.as_second()).max(0))
                            )
                        },
                    );
                    ui.label(egui::RichText::new(seen).small().color(t.color.ink_muted));
                });
                let reasons = data
                    .holds
                    .iter()
                    .filter(|hold| hold.instance == peer.instance)
                    .map(|hold| hold.reason.as_str())
                    .collect::<Vec<_>>();
                if !reasons.is_empty() {
                    ui.label(tr!(
                        language,
                        "group-peer-holds",
                        reasons = reasons.join(", ")
                    ));
                }
            }
        });
}

/// A link state as a chip, with its words.
fn link_chip(link: Option<PeerLink>, language: Language) -> Chip<'static> {
    match link {
        Some(PeerLink::Up) => Chip::new(Status::Done, language.t("group-link-up")),
        Some(PeerLink::Lost) => Chip::new(Status::NeedsYou, language.t("group-link-lost")),
        None => Chip::new(Status::Offline, language.t("group-link-unknown")),
    }
}

/// The open holds; the owner of a hold can release it.
fn holds(
    ui: &mut egui::Ui,
    data: &CoordinationDto,
    view: &View<'_>,
    language: Language,
) -> Option<Request> {
    let t = theme::tokens(ui.ctx());
    let mut request = None;
    Card::new()
        .fill_width()
        .title(language.t("group-holds-section"))
        .show(ui, |ui| {
            if data.holds.is_empty() {
                ui.label(language.t("group-holds-none"));
            }
            for (index, hold) in data.holds.iter().enumerate() {
                if index > 0 {
                    ui.add_space(t.space.inline);
                }
                if hold_row(ui, hold, view, language) {
                    request = Some(Request::Release(hold.id));
                }
            }
        });
    request
}

/// One hold; `true` when its release button was pressed.
fn hold_row(ui: &mut egui::Ui, hold: &HoldDto, view: &View<'_>, language: Language) -> bool {
    let t = theme::tokens(ui.ctx());
    let own = view.own == Some(hold.instance.as_str());
    let left = (hold.expires_at.0.as_second() - view.now_s).max(0);
    let mut release = false;
    ui.horizontal_wrapped(|ui| {
        if own {
            release = ui
                .add(
                    Button::secondary(language.t("group-hold-release")).accessible_name(tr!(
                        language,
                        "group-hold-release-named",
                        reason = hold.reason.as_str()
                    )),
                )
                .clicked();
        }
        ui.label(egui::RichText::new(&hold.reason).strong());
        ui.label(
            egui::RichText::new(tr!(
                language,
                "group-hold-by",
                instance = hold.instance.as_str()
            ))
            .small()
            .color(t.color.ink_muted),
        );
        ui.label(
            egui::RichText::new(tr!(language, "group-hold-left", time = seconds_text(left)))
                .small()
                .color(t.color.ink_muted),
        );
    });
    release
}

/// The resolved policies, read-only.
fn policies_card(
    ui: &mut egui::Ui,
    policies: &ferrosky_proto::coord::CoordPolicies,
    language: Language,
) {
    let yes_no = |value: bool| {
        if value {
            language.t("group-yes")
        } else {
            language.t("group-no")
        }
    };
    let seconds = |value: u32| tr!(language, "group-seconds", seconds = value);
    let on_lost = match policies.on_leader_lost {
        OnLeaderLostDto::Continue => language.t("group-policy-continue"),
        OnLeaderLostDto::Pause => language.t("group-policy-pause"),
        OnLeaderLostDto::Abort => language.t("group-policy-abort"),
    };
    Card::new()
        .fill_width()
        .title(language.t("group-policies-section"))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                for (label, value) in [
                    (
                        language.t("group-policy-max-wait"),
                        seconds(policies.max_wait_s),
                    ),
                    (
                        language.t("group-policy-prepare"),
                        seconds(policies.prepare_timeout_s),
                    ),
                    (
                        language.t("group-policy-settle"),
                        seconds(policies.settle_timeout_s),
                    ),
                    (
                        language.t("group-policy-coalesce"),
                        seconds(policies.coalesce_s),
                    ),
                    (language.t("group-policy-leader-lost"), on_lost.to_owned()),
                    (
                        language.t("group-policy-pause-guiding"),
                        yes_no(policies.pause_on_guiding_lost).to_owned(),
                    ),
                    (
                        language.t("group-policy-follow-target"),
                        yes_no(policies.follow_target).to_owned(),
                    ),
                    (
                        language.t("group-policy-follow-sequence"),
                        yes_no(policies.follow_group_sequence).to_owned(),
                    ),
                    (
                        language.t("group-policy-follower-moves"),
                        yes_no(policies.follower_may_move_mount).to_owned(),
                    ),
                ] {
                    pair(ui, label, &value);
                }
            });
        });
}

/// Status-strip chip for the group: role and link, or the barrier that runs. `None` when the
/// instance is standalone.
pub(crate) fn chip(data: &CoordinationDto, language: Language) -> Option<(Status, String)> {
    // (the link needs the operator, state of the link in words)
    let (lost, status, text) = match data.role {
        InstanceRole::Standalone => return None,
        InstanceRole::Leader => {
            let total = data.peers.len();
            let up = data
                .peers
                .iter()
                .filter(|peer| peer.link == PeerLink::Up)
                .count();
            if total == 0 {
                (
                    false,
                    Status::Idle,
                    language.t("group-chip-leader-alone").to_owned(),
                )
            } else {
                (
                    up < total,
                    if up < total {
                        Status::NeedsYou
                    } else {
                        Status::Done
                    },
                    tr!(language, "group-chip-leader", up = up, total = total),
                )
            }
        }
        InstanceRole::Follower => match data.leader_link {
            Some(PeerLink::Up) => (
                false,
                Status::Done,
                language.t("group-chip-follower-up").to_owned(),
            ),
            Some(PeerLink::Lost) => (
                true,
                Status::NeedsYou,
                language.t("group-chip-follower-lost").to_owned(),
            ),
            None => (
                false,
                Status::Offline,
                language.t("group-chip-follower-unknown").to_owned(),
            ),
        },
    };
    // A lost link outranks a running barrier: it needs the operator.
    if lost {
        return Some((status, text));
    }
    Some(
        data.active
            .as_ref()
            .filter(|active| running(active.phase))
            .map_or((status, text), |active| {
                (
                    Status::Running,
                    tr!(
                        language,
                        "group-chip-barrier",
                        kind = kind_label(active.kind, language),
                        phase = phase_label(active.phase, language)
                    ),
                )
            }),
    )
}

/// Whether a barrier in this phase holds the rig back.
fn running(phase: CoordPhase) -> bool {
    matches!(
        phase,
        CoordPhase::Requested
            | CoordPhase::Preparing
            | CoordPhase::Ready
            | CoordPhase::Executing
            | CoordPhase::Settling
    )
}

/// Why the own gate is closed, in words, while a barrier or a hold keeps the rig waiting.
pub(crate) fn banner_text(view: &View<'_>, language: Language) -> Option<String> {
    let data = view
        .data
        .filter(|data| data.role != InstanceRole::Standalone)?;
    if let Some(active) = data.active.as_ref().filter(|active| running(active.phase)) {
        let kind = kind_label(active.kind, language);
        let phase = phase_label(active.phase, language);
        let mine = view.own == Some(active.initiator.instance.as_str());
        return Some(if mine {
            tr!(language, "group-banner-running", kind = kind, phase = phase)
        } else {
            tr!(language, "group-banner-paused", kind = kind, phase = phase)
        });
    }
    data.holds
        .first()
        .map(|hold| tr!(language, "group-banner-hold", reason = hold.reason.as_str()))
}

/// The banner above Sequence and Capture; `true` when "Open group" was pressed.
pub(crate) fn banner(ui: &mut egui::Ui, view: &View<'_>, language: Language) -> bool {
    let Some(text) = banner_text(view, language) else {
        return false;
    };
    let opened = Banner::new(Severity::Warning, &text)
        .action(language.t("group-banner-open"))
        .show(ui)
        .action;
    ui.add_space(theme::space(ui).stack);
    opened
}

/// "3 s", "2 min 5 s".
fn seconds_text(seconds: i64) -> String {
    #[allow(clippy::cast_precision_loss)]
    duration_text(seconds as f64)
}

/// Unix seconds now.
pub(crate) fn now_s() -> i64 {
    Timestamp::now().0.as_second()
}

fn role_label(role: InstanceRole, language: Language) -> &'static str {
    match role {
        InstanceRole::Standalone => language.t("group-role-standalone"),
        InstanceRole::Leader => language.t("group-role-leader"),
        InstanceRole::Follower => language.t("group-role-follower"),
    }
}

fn phase_label(phase: CoordPhase, language: Language) -> &'static str {
    match phase {
        CoordPhase::Requested => language.t("group-phase-requested"),
        CoordPhase::Preparing => language.t("group-phase-preparing"),
        CoordPhase::Ready => language.t("group-phase-ready"),
        CoordPhase::Executing => language.t("group-phase-executing"),
        CoordPhase::Settling => language.t("group-phase-settling"),
        CoordPhase::Released => language.t("group-phase-released"),
        CoordPhase::Failed => language.t("group-phase-failed"),
        CoordPhase::Cancelled => language.t("group-phase-cancelled"),
    }
}

fn kind_label(kind: CoordKind, language: Language) -> &'static str {
    match kind {
        CoordKind::Dither => language.t("group-kind-dither"),
        CoordKind::MeridianFlip => language.t("group-kind-meridian-flip"),
        CoordKind::Centering => language.t("group-kind-centering"),
        CoordKind::TargetChange => language.t("group-kind-target-change"),
        CoordKind::Park => language.t("group-kind-park"),
        CoordKind::SafetyUnsafe => language.t("group-kind-safety-unsafe"),
        CoordKind::Hold => language.t("group-kind-hold"),
        CoordKind::GuidingStarted => language.t("group-kind-guiding-started"),
        CoordKind::GuidingStopped => language.t("group-kind-guiding-stopped"),
        CoordKind::GuidingLost => language.t("group-kind-guiding-lost"),
        CoordKind::GuidingRecovered => language.t("group-kind-guiding-recovered"),
        CoordKind::SequenceStart => language.t("group-kind-sequence-start"),
        CoordKind::SequenceStop => language.t("group-kind-sequence-stop"),
        CoordKind::SequenceAbort => language.t("group-kind-sequence-abort"),
        CoordKind::TargetChanged => language.t("group-kind-target-changed"),
        CoordKind::Custom => language.t("group-kind-custom"),
    }
}
