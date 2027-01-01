// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The workstation frame: top bar, the rail of night phases, the area header, the jobs panel,
//! keyboard shortcuts with their help sheet, and toasts. The top bar holds what runs now and the
//! always active STOP button.
//!
//! Every part is drawn from plain view data and answers with [`Action`]s; the application turns
//! actions into daemon requests. That keeps the frame testable without a daemon.

pub(crate) mod chips;
pub(crate) mod jobs_panel;
pub(crate) mod rail;
pub(crate) mod shortcuts;
pub(crate) mod stop;
#[cfg(test)]
mod tests;
pub(crate) mod toast;
pub(crate) mod top_bar;

pub(crate) use toast::Toasts;

use crate::i18n::tr;
use crate::plugins::PluginKey;
use crate::theme;
use crate::theme::components::{Status, TitleLevel, title};
use crate::ui_preferences::Language;
use eframe::egui;
use ferrosky_proto::Uuid;
use std::time::Instant;

/// A destination of the rail. All but Atlas follow the night; the pages of plugins come after them
/// and Settings sits in the footer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Area {
    /// Session checklist and the way into every phase.
    Tonight,
    /// Profiles, devices and discovery.
    Rig,
    /// Polar alignment.
    Polar,
    /// Focus and autofocus.
    Focus,
    /// Target search, favourites and coordinates.
    Targets,
    /// Interactive star chart and framing.
    Atlas,
    /// Live guiding, guide log, coach and incidents.
    Guiding,
    /// Exposures and the image viewer.
    Capture,
    /// The sequence editor and run.
    Sequence,
    /// The flat wizard.
    Calibration,
    /// The own page of a plugin. Its name comes from the plugin.
    Plugin(PluginKey),
    /// Workstation and profile settings.
    Settings,
}

impl Area {
    /// The night phases in rail order.
    pub(crate) const PHASES: [Self; 9] = [
        Self::Tonight,
        Self::Rig,
        Self::Polar,
        Self::Focus,
        Self::Targets,
        Self::Guiding,
        Self::Capture,
        Self::Sequence,
        Self::Calibration,
    ];

    /// Name in the rail and the area header. A plugin's own name is not known here.
    pub(crate) fn label(self, language: Language) -> &'static str {
        match self {
            Self::Tonight => language.t("shell-tonight"),
            Self::Rig => language.t("shell-rig"),
            Self::Polar => language.t("shell-polar"),
            Self::Focus => language.t("shell-focus"),
            Self::Targets => language.t("shell-targets"),
            Self::Atlas => language.t("shell-atlas"),
            Self::Guiding => language.t("guiding-state-guiding"),
            Self::Capture => language.t("shell-capture"),
            Self::Sequence => language.t("shell-sequence"),
            Self::Calibration => language.t("shell-calibration"),
            Self::Plugin(_) => language.t("settings-page-plugins"),
            Self::Settings => language.t("shell-settings"),
        }
    }

    /// Navigation order keeps the sky map next to the catalogue.
    pub(crate) fn rail() -> impl Iterator<Item = Self> + Clone {
        Self::PHASES.into_iter().flat_map(|area| {
            std::iter::once(area).chain((area == Self::Targets).then_some(Self::Atlas))
        })
    }

    /// Night phase index. Atlas and Settings are tools outside the checklist.
    pub(crate) fn phase(self) -> Option<usize> {
        Self::PHASES.iter().position(|area| *area == self)
    }

    /// The digit that opens this area with Ctrl: rail order, with 0 for the tenth.
    pub(crate) fn digit(self) -> Option<usize> {
        Self::rail()
            .position(|area| area == self)
            .map(|index| (index + 1) % 10)
    }

    /// The keyboard shortcut that opens this area ("Ctrl+3", "Ctrl+,").
    pub(crate) fn shortcut(self, modifier: &str) -> String {
        self.digit().map_or_else(
            || format!("{modifier}+,"),
            |digit| format!("{modifier}+{digit}"),
        )
    }
}

/// Sub-tabs of the Guiding area, the same in Simple and Advanced mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum GuidingTab {
    /// Live guiding controls.
    #[default]
    Live,
    /// Guide log viewer.
    Log,
    /// The Guiding Coach.
    Coach,
    /// The incident flight recorder.
    Incidents,
}

impl GuidingTab {
    /// Tabs in display order.
    pub(crate) const ALL: [Self; 4] = [Self::Live, Self::Log, Self::Coach, Self::Incidents];

    /// Tab label.
    pub(crate) fn label(self, language: Language) -> &'static str {
        match self {
            Self::Live => language.t("guide-log-live"),
            Self::Log => language.t("shell-guide-log"),
            Self::Coach => language.t("shell-coach"),
            Self::Incidents => language.t("shell-incidents"),
        }
    }
}

/// Where the window is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Nav {
    /// The open area.
    pub(crate) area: Area,
    /// The tab shown when Guiding is open.
    pub(crate) guiding: GuidingTab,
}

impl Default for Nav {
    fn default() -> Self {
        Self {
            area: Area::Tonight,
            guiding: GuidingTab::Live,
        }
    }
}

impl Nav {
    /// Open the next (`forward`) or previous sub-tab of the area; areas without tabs stay.
    pub(crate) fn cycle_tab(&mut self, forward: bool) {
        if self.area != Area::Guiding {
            return;
        }
        let all = GuidingTab::ALL;
        let index = all.iter().position(|tab| *tab == self.guiding).unwrap_or(0);
        let next = if forward {
            (index + 1) % all.len()
        } else {
            (index + all.len() - 1) % all.len()
        };
        self.guiding = all[next];
    }
}

/// One thing that can be stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stop {
    /// Abort the running exposure (and the rest of its capture).
    Exposure,
    /// Stop the mount (slews and moves).
    Mount,
    /// Stop guiding.
    Guiding,
    /// Stop the running sequence.
    Sequence,
}

impl Stop {
    /// Every stop.
    pub(crate) const ALL: [Self; 4] = [Self::Exposure, Self::Mount, Self::Guiding, Self::Sequence];

    /// Position in [`Self::ALL`].
    pub(crate) fn index(self) -> usize {
        match self {
            Self::Exposure => 0,
            Self::Mount => 1,
            Self::Guiding => 2,
            Self::Sequence => 3,
        }
    }

    /// Button label: a verb and what it stops.
    pub(crate) fn label(self, language: Language) -> &'static str {
        match self {
            Self::Exposure => language.t("shell-abort-exposure"),
            Self::Mount => language.t("shell-stop-mount"),
            Self::Guiding => language.t("guiding-stop-guiding"),
            Self::Sequence => language.t("shell-stop-sequence"),
        }
    }
}

/// What a confirmation asks about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Confirm {
    /// One stop (Esc).
    One(Stop),
    /// Every active stop (Ctrl+Shift+Esc).
    All,
}

/// What can be stopped now: for each stop, `Some(state in words)` while its action runs.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Safety {
    /// Running state per stop, in [`Stop::ALL`] order.
    pub(crate) active: [Option<String>; 4],
    /// Frames of the capture this window started that have not finished.
    pub(crate) frames_left: Option<u32>,
}

impl Safety {
    /// Whether `stop` has something to stop.
    pub(crate) fn is_active(&self, stop: Stop) -> bool {
        self.active[stop.index()].is_some()
    }

    /// Whether any stop is active.
    pub(crate) fn any(&self) -> bool {
        self.active.iter().any(Option::is_some)
    }
}

/// Something the frame asks the application to do.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Action {
    /// Open an area.
    Open(Area),
    /// Open Rig on a device slot.
    OpenDevice(ferrosky_proto::DeviceKindDto),
    /// Open Rig on the Group tab.
    OpenGroup,
    /// Open Guiding on a tab.
    Guiding(GuidingTab),
    /// Next (`true`) or previous sub-tab.
    CycleTab(bool),
    /// Run one stop now.
    Stop(Stop),
    /// Stop everything now.
    StopAll,
    /// Ask before stopping (keyboard path).
    Confirm(Confirm),
    /// Show or hide the jobs panel.
    ToggleJobs,
    /// Switch Night on or off.
    ToggleNight,
    /// Change the night ceiling by this step.
    Dim(f32),
    /// Show the keyboard shortcut sheet.
    Help,
    /// Show the next waiting prompt.
    ShowPrompts,
    /// Open the end-of-session checklist.
    EndSession,
    /// Ask about opening the observatory.
    OpenObservatory,
    /// Close the first-steps list for good.
    HideFirstSteps,
    /// Open Settings on a page.
    Settings(crate::app::SettingsTab),
    /// Open the connection screen.
    Connection,
    /// Go to the instance with this port on the same computer.
    Instance(u16),
    /// Retry the connection.
    Retry,
    /// Open the first-run setup again.
    Setup,
    /// Create a diagnostics bundle.
    Diagnostics,
    /// About Ferrosky.
    About,
    /// Do not mention this new version again.
    HideUpdate,
    /// Cancel a job.
    CancelJob(Uuid),
}

/// Frame state the application keeps between frames.
#[derive(Default)]
pub(crate) struct Shell {
    /// The open area and tab.
    pub(crate) nav: Nav,
    /// The jobs side panel is open.
    pub(crate) jobs_open: bool,
    /// The shortcut sheet is open.
    pub(crate) help_open: bool,
    /// An open stop confirmation.
    pub(crate) confirm: Option<Confirm>,
    /// Transient messages.
    pub(crate) toasts: Toasts,
    /// When each stop became active, to pick the most recent one for Esc.
    active_since: [Option<Instant>; 4],
}

impl Shell {
    /// Record which stops are active this frame; a confirmation whose stop ended closes.
    pub(crate) fn observe(&mut self, safety: &Safety) {
        let now = Instant::now();
        for stop in Stop::ALL {
            let slot = &mut self.active_since[stop.index()];
            match (safety.is_active(stop), *slot) {
                (true, None) => *slot = Some(now),
                (false, Some(_)) => *slot = None,
                _ => {}
            }
        }
        match self.confirm {
            Some(Confirm::One(stop)) if !safety.is_active(stop) => self.confirm = None,
            Some(Confirm::All) if !safety.any() => self.confirm = None,
            _ => {}
        }
    }

    /// The stop whose action started last, for Esc.
    pub(crate) fn most_recent(&self) -> Option<Stop> {
        Stop::ALL
            .into_iter()
            .filter_map(|stop| self.active_since[stop.index()].map(|since| (since, stop)))
            .max_by_key(|(since, stop)| (*since, std::cmp::Reverse(stop.index())))
            .map(|(_, stop)| stop)
    }
}

/// State of each night phase for the rail marks, in [`Area::PHASES`] order.
pub(crate) type Phases = [Status; 9];

/// State in words, for accessible names and the Tonight list.
pub(crate) fn status_word(status: Status, language: Language) -> &'static str {
    match status {
        Status::Idle => language.t("shell-not-started"),
        Status::Running => language.t("shell-running"),
        Status::Done => language.t("shell-done"),
        Status::NeedsYou => language.t("shell-needs-you"),
        Status::Failed => language.t("shell-failed"),
        Status::Offline => language.t("shell-offline"),
    }
}

/// Name of the shortcut modifier on this platform.
pub(crate) fn modifier(ctx: &egui::Context, language: Language) -> &'static str {
    if ctx.os() == egui::os::OperatingSystem::Mac {
        language.t("shell-key-cmd")
    } else {
        language.t("shell-key-ctrl")
    }
}

/// Inner margin from token points (whole numbers by construction).
pub(crate) fn margin(x: f32, y: f32) -> egui::Margin {
    #[allow(clippy::cast_possible_truncation)]
    egui::Margin::symmetric(x as i8, y as i8)
}

/// "52 s", "3 min 5 s", "2 h 10 min".
pub(crate) fn duration_text(seconds: f64) -> String {
    let seconds = seconds.round().max(0.0);
    if seconds < 60.0 {
        format!("{seconds:.0} s")
    } else if seconds < 3600.0 {
        format!(
            "{:.0} min {:.0} s",
            (seconds / 60.0).floor(),
            seconds % 60.0
        )
    } else {
        format!(
            "{:.0} h {:.0} min",
            (seconds / 3600.0).floor(),
            ((seconds % 3600.0) / 60.0).floor()
        )
    }
}

/// Area title and, for Guiding, its tabs (title first, then tabs).
pub(crate) fn area_header(ui: &mut egui::Ui, nav: Nav, language: Language) -> Option<Action> {
    let mut action = None;
    title(ui, TitleLevel::Area, nav.area.label(language));
    if nav.area == Area::Guiding {
        let modifier = modifier(ui.ctx(), language);
        let theme = theme::tokens(ui.ctx()).theme;
        ui.horizontal_wrapped(|ui| {
            for tab in GuidingTab::ALL {
                if theme::tab(ui, theme, nav.guiding == tab, tab.label(language))
                    .on_hover_text(tr!(language, "shell-keys-next-tab", modifier = modifier))
                    .clicked()
                {
                    action = Some(Action::Guiding(tab));
                }
            }
        });
        ui.separator();
    }
    action
}

fn work_area_id() -> egui::Id {
    egui::Id::unique("ferrosky.work-area")
}

/// Remember the room left between the top bar and the side panels. Call before the page is drawn.
pub(crate) fn set_work_area(root: &egui::Ui) {
    let area = root.available_rect_before_wrap();
    root.ctx()
        .data_mut(|data| data.insert_temp(work_area_id(), area));
}

/// The room the current page has. It stays the same while the page scrolls.
pub(crate) fn work_area(ctx: &egui::Context) -> egui::Rect {
    ctx.data(|data| data.get_temp(work_area_id()))
        .unwrap_or_else(|| ctx.content_rect())
}
