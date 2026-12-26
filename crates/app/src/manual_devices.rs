// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/Equipment/MyFilterWheel/ManualFilterWheel.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/Equipment/MyRotator/ManualRotator.cs

//! A filter wheel and a rotator that the user turns by hand. Every move opens a prompt and lasts
//! until somebody answers it in any client.
//!
//! Unlike N.I.N.A., the filter is unknown until the first change, "Cancel" fails the move, and an
//! unanswered prompt fails it after [`ANSWER_TIMEOUT`], so that a sequence can end the night.

// The driver traits are async; these answers need no waiting.
#![allow(clippy::unused_async_trait_impl)]

use std::sync::Arc;
use std::time::Duration;

use ferrosky_core::CancellationToken;
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::kind::DeviceKind;
use ferrosky_equipment::state::{FilterWheelCaps, FilterWheelStatus, RotatorCaps, RotatorStatus};
use ferrosky_equipment::traits::filterwheel::FilterWheelDriver;
use ferrosky_equipment::traits::rotator::RotatorDriver;
use ferrosky_equipment::{
    ActorCtx, AnyHandle, DeviceDescriptor, DeviceProvider, spawn_filter_wheel, spawn_rotator,
};
use ferrosky_profile::ProfileStore;
use futures::future::BoxFuture;
use parking_lot::Mutex;

use crate::prompt::{PromptKind, PromptResolution, PromptService};

const BACKEND: &str = "manual";
const FILTER_WHEEL_ID: &str = "manual:filter-wheel";
const ROTATOR_ID: &str = "manual:rotator";

/// How long a move waits for the user.
pub(crate) const ANSWER_TIMEOUT: Duration = Duration::from_hours(1);

/// Offers the manual filter wheel and the manual rotator.
pub(crate) struct ManualProvider {
    prompts: Arc<PromptService>,
    profiles: Arc<ProfileStore>,
    // Kept over a reconnect: the hardware does not change when the driver closes.
    slot: Arc<Mutex<Option<u16>>>,
    rotation: Arc<Mutex<Rotation>>,
}

impl ManualProvider {
    pub(crate) fn new(prompts: Arc<PromptService>, profiles: Arc<ProfileStore>) -> Self {
        Self {
            prompts,
            profiles,
            slot: Arc::default(),
            rotation: Arc::default(),
        }
    }
}

impl DeviceProvider for ManualProvider {
    fn backend(&self) -> &str {
        BACKEND
    }

    fn discover(&self, kind: DeviceKind) -> BoxFuture<'_, DeviceResult<Vec<DeviceDescriptor>>> {
        let (id, name, description) = match kind {
            DeviceKind::FilterWheel => (
                FILTER_WHEEL_ID,
                "Manual filter wheel",
                "Ferrosky asks you to change the filter and waits. The filters come from the profile.",
            ),
            DeviceKind::Rotator => (
                ROTATOR_ID,
                "Manual rotator",
                "Ferrosky asks you to turn the camera and waits.",
            ),
            _ => return Box::pin(async { Ok(Vec::new()) }),
        };
        let mut descriptor = DeviceDescriptor::new(id, name, BACKEND, kind);
        description.clone_into(&mut descriptor.description);
        Box::pin(async { Ok(vec![descriptor]) })
    }

    fn open(&self, ctx: ActorCtx) -> BoxFuture<'_, DeviceResult<AnyHandle>> {
        Box::pin(async move {
            let question = Question::new(self.prompts.clone(), ctx.shutdown.clone());
            Ok(match ctx.kind {
                DeviceKind::FilterWheel => spawn_filter_wheel(
                    ManualFilterWheel {
                        question,
                        profiles: self.profiles.clone(),
                        slot: self.slot.clone(),
                    },
                    ctx,
                )
                .into(),
                DeviceKind::Rotator => spawn_rotator(
                    ManualRotator {
                        question,
                        state: self.rotation.clone(),
                    },
                    ctx,
                )
                .into(),
                _ => return Err(DeviceError::not_supported("manual device")),
            })
        })
    }
}

/// What the user did with the open prompt.
#[derive(Default)]
enum Answer {
    /// Nothing is open.
    #[default]
    Idle,
    /// The prompt is on the screen.
    Waiting,
    /// The move failed; reported once.
    Failed(DeviceError),
}

/// The open prompt of one device.
struct Question {
    prompts: Arc<PromptService>,
    shutdown: CancellationToken,
    answer: Arc<Mutex<Answer>>,
    cancel: CancellationToken,
}

impl Question {
    fn new(prompts: Arc<PromptService>, shutdown: CancellationToken) -> Self {
        Self {
            prompts,
            shutdown,
            answer: Arc::default(),
            cancel: CancellationToken::new(),
        }
    }

    /// Open the prompt and return at once. `done` runs when the user confirms the move.
    fn ask(
        &mut self,
        kind: PromptKind,
        title: &'static str,
        message: String,
        done: impl FnOnce() + Send + 'static,
    ) {
        self.close();
        self.cancel = self.shutdown.child_token();
        // A fresh slot: a prompt that closes late cannot answer the next one.
        self.answer = Arc::new(Mutex::new(Answer::Waiting));
        let (prompts, cancel, answer) = (
            self.prompts.clone(),
            self.cancel.clone(),
            self.answer.clone(),
        );
        tokio::spawn(async move {
            let options = vec!["Done".to_owned(), "Cancel".to_owned()];
            let resolution = prompts
                .ask_detailed(
                    kind,
                    title,
                    &message,
                    options,
                    1,
                    ANSWER_TIMEOUT,
                    &cancel,
                    |_| {},
                )
                .await;
            let mut answer = answer.lock();
            *answer = match resolution {
                PromptResolution::Answered(0) if !cancel.is_cancelled() => {
                    done();
                    Answer::Idle
                }
                PromptResolution::TimedOut => Answer::Failed(
                    DeviceError::new(ErrorKind::Timeout, "nobody confirmed the manual change")
                        .with_reason("manual-change-unanswered"),
                ),
                PromptResolution::Answered(1) => Answer::Failed(
                    DeviceError::new(ErrorKind::Driver, "the user did not make the manual change")
                        .with_reason("manual-change-refused"),
                ),
                PromptResolution::Answered(_) | PromptResolution::Cancelled => {
                    Answer::Failed(DeviceError::cancelled())
                }
            };
        });
    }

    /// Close the prompt; the move does not happen.
    fn close(&mut self) {
        self.cancel.cancel();
        self.answer = Arc::default();
    }

    /// Whether the user is still busy, or why the move failed.
    fn waiting(&self) -> DeviceResult<bool> {
        let mut answer = self.answer.lock();
        match std::mem::take(&mut *answer) {
            Answer::Idle => Ok(false),
            Answer::Waiting => {
                *answer = Answer::Waiting;
                Ok(true)
            }
            Answer::Failed(error) => Err(error),
        }
    }
}

impl Drop for Question {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

struct ManualFilterWheel {
    question: Question,
    profiles: Arc<ProfileStore>,
    slot: Arc<Mutex<Option<u16>>>,
}

impl ManualFilterWheel {
    /// Names by slot. A profile without filters gets one, as in N.I.N.A.
    fn names(&self) -> Vec<String> {
        let profile = self.profiles.active();
        let filters = &profile.settings.filters;
        let count = filters.iter().map(|f| f.slot).max().unwrap_or(0) + 1;
        (0..count)
            .map(|slot| {
                filters
                    .iter()
                    .find(|f| f.slot == slot)
                    .map_or_else(|| format!("Filter {}", slot + 1), |f| f.name.clone())
            })
            .collect()
    }
}

impl FilterWheelDriver for ManualFilterWheel {
    async fn connect(&mut self) -> DeviceResult<()> {
        Ok(())
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.question.close();
        Ok(())
    }

    async fn capabilities(&mut self) -> DeviceResult<FilterWheelCaps> {
        Ok(FilterWheelCaps {
            names: self.names(),
            focus_offsets: Vec::new(),
        })
    }

    async fn status(&mut self) -> DeviceResult<FilterWheelStatus> {
        let moving = self.question.waiting()?;
        let slot = if moving { None } else { *self.slot.lock() };
        Ok(FilterWheelStatus {
            slot,
            filter_name: slot.and_then(|slot| self.names().get(usize::from(slot)).cloned()),
            moving,
        })
    }

    async fn set_slot(&mut self, slot: u16) -> DeviceResult<()> {
        if *self.slot.lock() == Some(slot) {
            return Ok(());
        }
        let filter = self
            .names()
            .get(usize::from(slot))
            .cloned()
            .ok_or_else(|| {
                DeviceError::invalid(format!("no filter in slot {slot}"))
                    .with_reason("filter-slot-unnamed")
                    .with_arg("slot", (slot + 1).to_string())
            })?;
        let message = format!("Put the filter {filter} into the light path, then confirm.");
        let current = self.slot.clone();
        self.question.ask(
            PromptKind::ManualFilterChange { filter },
            "Change the filter",
            message,
            move || *current.lock() = Some(slot),
        );
        Ok(())
    }

    async fn cancel_move(&mut self) -> DeviceResult<()> {
        self.question.close();
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct Rotation {
    position_deg: f64,
    target_deg: f64,
    reversed: bool,
}

struct ManualRotator {
    question: Question,
    state: Arc<Mutex<Rotation>>,
}

impl RotatorDriver for ManualRotator {
    async fn connect(&mut self) -> DeviceResult<()> {
        Ok(())
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.question.close();
        Ok(())
    }

    async fn capabilities(&mut self) -> DeviceResult<RotatorCaps> {
        Ok(RotatorCaps {
            can_move: true,
            can_move_mechanical: false,
            can_sync: true,
            can_halt: true,
            can_reverse: true,
        })
    }

    async fn status(&mut self) -> DeviceResult<RotatorStatus> {
        let moving = self.question.waiting()?;
        let state = *self.state.lock();
        Ok(RotatorStatus {
            position_deg: state.position_deg,
            mechanical_position_deg: None,
            target_position_deg: moving.then_some(state.target_deg),
            moving,
            reversed: Some(state.reversed),
        })
    }

    async fn move_to(&mut self, angle_deg: f64) -> DeviceResult<()> {
        let turn_deg = {
            let mut state = self.state.lock();
            state.target_deg = angle_deg;
            let turn = shortest_turn(state.position_deg, angle_deg);
            if state.reversed { -turn } else { turn }
        };
        // Less than the prompt can show.
        if turn_deg.abs() < 0.05 {
            self.state.lock().position_deg = angle_deg;
            return Ok(());
        }
        let direction = if turn_deg < 0.0 {
            "counterclockwise"
        } else {
            "clockwise"
        };
        let message = format!(
            "Turn the camera {:.1} degrees {direction}, to {angle_deg:.1} degrees, then confirm.",
            turn_deg.abs()
        );
        let state = self.state.clone();
        self.question.ask(
            PromptKind::ManualRotator {
                target_deg: angle_deg,
                turn_deg,
            },
            "Turn the camera",
            message,
            move || state.lock().position_deg = angle_deg,
        );
        Ok(())
    }

    async fn sync(&mut self, angle_deg: f64) -> DeviceResult<()> {
        self.state.lock().position_deg = angle_deg;
        Ok(())
    }

    async fn halt(&mut self) -> DeviceResult<()> {
        self.question.close();
        Ok(())
    }

    async fn set_reverse(&mut self, reversed: bool) -> DeviceResult<()> {
        self.state.lock().reversed = reversed;
        Ok(())
    }
}

/// Signed way from `from` to `to`, at most half a turn.
fn shortest_turn(from: f64, to: f64) -> f64 {
    let turn = (to - from).rem_euclid(360.0);
    if turn > 180.0 { turn - 360.0 } else { turn }
}

#[cfg(test)]
mod tests;
