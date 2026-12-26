// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The optical path of a run: cover, illuminator and operator confirmations.
//!
//! A motorized cover is moved; a manual one is confirmed through a `flatCover` prompt when
//! the run is interactive. Each confirmation holds until a different setup is needed, so a
//! run with several panel entries asks once.

use std::{collections::HashMap, time::Duration};

use ferrosky_core::CancellationToken;
use ferrosky_equipment::{CalibratorState, CoverState, FlatDeviceHandle};
use ferrosky_proto::{FlatMode, FlatRunPhase};

use super::{
    CoverPolicy,
    acquire::{FlatError, require_safe, set_light},
    report::Reporter,
};
use crate::{
    CoreHandle,
    prompt::{PromptKind, PromptResolution},
};

/// What an entry needs in front of the telescope.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Setup {
    /// Illuminated panel over the aperture.
    Panel,
    /// Open optical path, illuminator off.
    Sky,
    /// Light-tight cover, illuminator off.
    Dark,
}

impl Setup {
    pub(super) fn of(mode: FlatMode) -> Self {
        match mode {
            FlatMode::Sky => Self::Sky,
            FlatMode::TrainedDark => Self::Dark,
            FlatMode::AutoExposure | FlatMode::AutoBrightness | FlatMode::Trained => Self::Panel,
        }
    }

    fn prompt(self) -> (&'static str, &'static str) {
        match self {
            Self::Panel => (
                "Flat panel",
                "Place the flat panel over the telescope aperture, then choose Done.",
            ),
            Self::Sky => (
                "Open the optical path",
                "Remove the flat panel or telescope cover for sky flats, then choose Done.",
            ),
            Self::Dark => (
                "Cover the telescope",
                "Cover the telescope light-tight for dark flats, then choose Done.",
            ),
        }
    }
}

/// Options of a cover prompt, in order: confirm, skip the entries, abort the run.
pub const COVER_PROMPT_OPTIONS: [&str; 3] = ["Done", "Skip", "Abort run"];
const SKIP: usize = 1;

/// Result of preparing a setup.
pub(super) enum Prepared {
    /// The optical path is ready.
    Ready,
    /// The operator skipped the setup; entries needing it are skipped with this reason.
    Skipped(String),
}

/// Operator decision that holds for the rest of the run.
#[derive(Clone)]
enum Declined {
    Skipped(String),
    Failed(String),
}

/// What the run changed and must restore.
#[derive(Clone, Copy, Default)]
struct Touched {
    light: bool,
    cover: bool,
}

/// Cover and illuminator state of one run.
pub(super) struct Optics {
    panel: Option<FlatDeviceHandle>,
    can_close: bool,
    can_light: bool,
    initial_cover: Option<CoverState>,
    shutter: bool,
    policy: CoverPolicy,
    touched: Touched,
    confirmed: Option<Setup>,
    declined: HashMap<Setup, Declined>,
}

impl Optics {
    pub(super) fn new(core: &CoreHandle, policy: CoverPolicy) -> Self {
        let panel = core
            .equipment()
            .flat_device()
            .filter(|handle| handle.is_connected());
        let state = panel.as_ref().map(|handle| handle.state());
        let caps = state.as_ref().and_then(|state| state.capabilities.as_ref());
        let shutter = core
            .equipment()
            .camera()
            .and_then(|camera| camera.state().capabilities)
            .is_some_and(|caps| caps.has_shutter);
        Self {
            can_close: caps.is_some_and(|caps| caps.can_set_cover),
            can_light: caps.is_some_and(|caps| caps.can_set_light),
            initial_cover: state
                .as_ref()
                .and_then(|state| state.status.as_ref()?.cover),
            panel,
            shutter,
            policy,
            touched: Touched::default(),
            confirmed: None,
            declined: HashMap::new(),
        }
    }

    /// The connected flat device, if any.
    pub(super) fn panel(&self) -> Option<&FlatDeviceHandle> {
        self.panel.as_ref().filter(|panel| panel.is_connected())
    }

    fn cover(&self) -> Option<CoverState> {
        self.panel()?.state().status?.cover
    }

    fn calibrator(&self) -> Option<CalibratorState> {
        self.panel()?.state().status?.calibrator
    }

    /// Bring the optical path into `setup`, asking the operator where no motor can.
    pub(super) async fn prepare(
        &mut self,
        core: &CoreHandle,
        report: &Reporter,
        index: usize,
        setup: Setup,
    ) -> Result<Prepared, FlatError> {
        match self.declined.get(&setup) {
            Some(Declined::Skipped(reason)) => return Ok(Prepared::Skipped(reason.clone())),
            Some(Declined::Failed(reason)) => return Err(reason.clone().into()),
            None => {}
        }
        report.phase(FlatRunPhase::Setup, Some(index));
        let token = report.ctx.token.clone();
        match setup {
            Setup::Panel => self.prepare_panel(core, report, index, &token).await,
            Setup::Sky => self.prepare_sky(core, report, index, &token).await,
            Setup::Dark => self.prepare_dark(core, report, index, &token).await,
        }
    }

    async fn prepare_panel(
        &mut self,
        core: &CoreHandle,
        report: &Reporter,
        index: usize,
        token: &CancellationToken,
    ) -> Result<Prepared, FlatError> {
        let panel = self
            .panel()
            .cloned()
            .ok_or("flat illuminator is not connected")?;
        if self.can_close {
            if self.cover() != Some(CoverState::Closed) {
                self.touched.cover = true;
                panel
                    .close_cover(token)
                    .await
                    .map_err(|error| error.to_string())?;
            }
        } else if let Some(skipped) = self.confirm(core, report, index, Setup::Panel).await? {
            return Ok(skipped);
        }
        if self.can_light {
            self.touched.light = true;
            set_light(&panel, true, token).await?;
        } else if self.calibrator() != Some(CalibratorState::Ready) {
            return Err("flat illuminator is not ready and cannot be switched on".into());
        }
        Ok(Prepared::Ready)
    }

    async fn prepare_sky(
        &mut self,
        core: &CoreHandle,
        report: &Reporter,
        index: usize,
        token: &CancellationToken,
    ) -> Result<Prepared, FlatError> {
        let interactive = matches!(self.policy, CoverPolicy::Prompt { .. });
        if interactive && let Some(panel) = self.panel().cloned() {
            // Interactive runs prepare the path themselves; sequencer instructions only check.
            if self.can_light
                && matches!(
                    self.calibrator(),
                    Some(CalibratorState::Ready | CalibratorState::NotReady)
                )
            {
                self.touched.light = true;
                set_light(&panel, false, token).await?;
            }
            if self.can_close && self.cover() != Some(CoverState::Open) {
                require_safe(core)?;
                self.touched.cover = true;
                panel
                    .open_cover(token)
                    .await
                    .map_err(|error| error.to_string())?;
            }
        }
        if interactive
            && !self.can_close
            && matches!(self.confirmed, Some(Setup::Panel | Setup::Dark))
            && let Some(skipped) = self.confirm(core, report, index, Setup::Sky).await?
        {
            return Ok(skipped);
        }
        if let Some(status) = self.panel().and_then(|panel| panel.state().status)
            && (status.cover == Some(CoverState::Closed)
                || matches!(
                    status.calibrator,
                    Some(CalibratorState::Ready | CalibratorState::NotReady)
                ))
        {
            return Err(
                "sky flats require an open optical path and the flat illuminator switched off"
                    .into(),
            );
        }
        Ok(Prepared::Ready)
    }

    async fn prepare_dark(
        &mut self,
        core: &CoreHandle,
        report: &Reporter,
        index: usize,
        token: &CancellationToken,
    ) -> Result<Prepared, FlatError> {
        let covered = self.can_close || self.cover() == Some(CoverState::Closed) || self.shutter;
        if let CoverPolicy::Unattended { confirmed } = self.policy
            && !covered
            && !confirmed
        {
            return Err(
                "trained dark flats require a closed cover, mechanical shutter or coverConfirmed"
                    .into(),
            );
        }
        if let Some(panel) = self.panel().cloned() {
            if self.can_close && self.cover() != Some(CoverState::Closed) {
                self.touched.cover = true;
                panel
                    .close_cover(token)
                    .await
                    .map_err(|error| error.to_string())?;
            }
            if self.can_light {
                self.touched.light = true;
                set_light(&panel, false, token).await?;
            }
        }
        if !covered && let Some(skipped) = self.confirm(core, report, index, Setup::Dark).await? {
            return Ok(skipped);
        }
        Ok(Prepared::Ready)
    }

    /// Ask the operator for a manual setup unless it is confirmed already. Returns
    /// `Some(Skipped)` when the operator skipped it. Unattended runs never ask.
    async fn confirm(
        &mut self,
        core: &CoreHandle,
        report: &Reporter,
        index: usize,
        setup: Setup,
    ) -> Result<Option<Prepared>, FlatError> {
        let CoverPolicy::Prompt { timeout } = self.policy else {
            return Ok(None);
        };
        if self.confirmed == Some(setup) {
            return Ok(None);
        }
        let resolution = ask(core, report, index, setup, timeout).await;
        match resolution {
            PromptResolution::Answered(0) => {
                self.confirmed = Some(setup);
                Ok(None)
            }
            PromptResolution::Answered(SKIP) => {
                let reason = format!("the operator skipped the {} setup", label(setup));
                self.declined
                    .insert(setup, Declined::Skipped(reason.clone()));
                Ok(Some(Prepared::Skipped(reason)))
            }
            PromptResolution::Answered(_) => {
                report.ctx.token.cancel();
                Err("flat run aborted by the operator".into())
            }
            PromptResolution::TimedOut => {
                let reason = format!("{} confirmation timed out", label(setup));
                self.declined
                    .insert(setup, Declined::Failed(reason.clone()));
                Err(reason.into())
            }
            PromptResolution::Cancelled => Err("flat run cancelled".into()),
        }
    }

    /// Switch the light off and restore the cover. Cover moves only follow a successful run.
    pub(super) async fn cleanup(
        &self,
        core: &CoreHandle,
        report: &Reporter,
        succeeded: bool,
        keep_panel_closed: Option<bool>,
    ) -> Result<(), String> {
        let Some(panel) = self.panel() else {
            return Ok(());
        };
        if self.touched.light {
            let light_off = tokio::time::timeout(Duration::from_secs(8), panel.set_light(false))
                .await
                .map_err(|_| "timed out turning off the flat illuminator".to_owned())
                .and_then(|outcome| outcome.map_err(|error| error.to_string()));
            if let Err(cleanup) = light_off {
                // The frames are kept. Report the panel state so the operator can switch it off
                // before light frames are taken.
                tracing::warn!(%cleanup, "flat illuminator could not be switched off");
                report.warn(format!(
                    "flat illuminator cleanup failed, check that it is off: {cleanup}"
                ));
            }
        }
        let token = &report.ctx.token;
        if !succeeded
            || token.is_cancelled()
            || !self.can_close
            || !(self.touched.cover || keep_panel_closed.is_some())
        {
            return Ok(());
        }
        let open = !keep_panel_closed.unwrap_or(self.initial_cover != Some(CoverState::Open));
        if open {
            // N.I.N.A. opens the cover unconditionally. Ferrosky leaves it closed while the
            // safety monitor reports unsafe conditions, so a panel flat in the rain does not
            // expose the optics, and reports why.
            if let Err(reason) = require_safe(core) {
                tracing::warn!(%reason, "flat cover left closed");
                report.warn(format!("flat cover left closed: {reason}"));
            } else if self.cover() != Some(CoverState::Open) {
                panel
                    .open_cover(token)
                    .await
                    .map_err(|error| error.to_string())?;
            }
        } else if self.touched.cover && self.cover() != Some(CoverState::Closed) {
            panel
                .close_cover(token)
                .await
                .map_err(|error| error.to_string())?;
        }
        Ok(())
    }
}

fn label(setup: Setup) -> &'static str {
    match setup {
        Setup::Panel => "flat panel",
        Setup::Sky => "open optical path",
        Setup::Dark => "dark cover",
    }
}

async fn ask(
    core: &CoreHandle,
    report: &Reporter,
    index: usize,
    setup: Setup,
    timeout: Duration,
) -> PromptResolution {
    let (title, message) = setup.prompt();
    report.phase(FlatRunPhase::AwaitingCover, Some(index));
    let resolution = core
        .prompts()
        .ask_detailed(
            PromptKind::FlatCover,
            title,
            message,
            COVER_PROMPT_OPTIONS
                .iter()
                .map(|option| (*option).to_owned())
                .collect(),
            SKIP,
            timeout,
            &report.ctx.token,
            |prompt| report.update(|status| status.prompt_id = Some(prompt.id)),
        )
        .await;
    report.update(|status| {
        status.prompt_id = None;
        status.phase = FlatRunPhase::Setup;
    });
    resolution
}
