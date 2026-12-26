// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
//! Tests that draw a whole window.
//!
//! `egui_kittest` hands a test a `Ui` with a margin of its own. The application gets one that
//! fills the window, so the tests make the same one.

use eframe::egui;
use egui_kittest::{Harness, HarnessBuilder};

/// The `Ui` the application gets: the whole window without a margin.
pub(crate) fn root(ctx: &egui::Context) -> egui::Ui {
    egui::Ui::new(
        ctx.clone(),
        egui::Id::unique("test-window"),
        egui::UiBuilder::new()
            .layer_id(egui::LayerId::background())
            .max_rect(ctx.content_rect()),
    )
}

/// One frame without a harness.
pub(crate) trait RunCtx {
    /// Like `run_ui`, with the context.
    fn run_ctx(&self, input: egui::RawInput, frame: impl FnMut(&egui::Context))
    -> egui::FullOutput;
}

impl RunCtx for egui::Context {
    fn run_ctx(
        &self,
        input: egui::RawInput,
        mut frame: impl FnMut(&egui::Context),
    ) -> egui::FullOutput {
        let mut output = self.run_ui(input, |ui| frame(&ui.ctx().clone()));
        // Nobody paints this frame, and egui wants to hear that its textures are not needed.
        output.textures_delta.clear();
        output
    }
}

/// Build a harness around code that starts from the context.
pub(crate) trait BuildCtx<State> {
    /// Like `build_ui_state`, with the context.
    fn build_ctx_state<'a>(
        self,
        app: impl FnMut(&egui::Context, &mut State) + 'a,
        state: State,
    ) -> Harness<'a, State>;
}

impl<State> BuildCtx<State> for HarnessBuilder<State> {
    fn build_ctx_state<'a>(
        self,
        mut app: impl FnMut(&egui::Context, &mut State) + 'a,
        state: State,
    ) -> Harness<'a, State> {
        self.build_ui_state(move |ui, state| app(&ui.ctx().clone(), state), state)
    }
}

/// The same without a state.
pub(crate) trait BuildCtxOnly {
    /// Like `build_ui`, with the context.
    fn build_ctx<'a>(self, app: impl FnMut(&egui::Context) + 'a) -> Harness<'a>;
}

impl BuildCtxOnly for HarnessBuilder<()> {
    fn build_ctx<'a>(self, mut app: impl FnMut(&egui::Context) + 'a) -> Harness<'a> {
        self.build_ui(move |ui| app(&ui.ctx().clone()))
    }
}
