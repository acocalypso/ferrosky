// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/Equipment/MyGuider/MGENGuider.cs

//! The remote display of the hand controller: LEDs, screen and buttons.

use ferrosky_guiding::GuiderError;

use crate::device::{Button, DisplayImage, LedState};
use crate::guider::MgenGuider;

/// Remote control of a connected MGEN. Commands queue behind a running one, so during an
/// MGEN-2 star search they answer only when it has ended.
#[derive(Clone)]
pub struct MgenRemote {
    pub(crate) guider: MgenGuider,
}

impl MgenRemote {
    /// Press and release a button.
    pub async fn press(&self, button: Button) -> Result<(), GuiderError> {
        self.guider.call(move |d| d.press(button)).await
    }

    /// The button LEDs.
    pub async fn leds(&self) -> Result<LedState, GuiderError> {
        self.guider.call(|d| d.leds()).await
    }

    /// The current screen.
    pub async fn display(&self) -> Result<DisplayImage, GuiderError> {
        self.guider.call(|d| d.display()).await
    }
}
