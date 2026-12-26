// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) the N.I.N.A. Three Point Polar Alignment contributors
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/Avalon/UniversalPolarAlignment.cs
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/UniversalPolarAlignmentBase.cs (defaults of the shared driver)

//! Avalon Universal Polar Alignment System.

use std::time::Duration;

use crate::adjuster::AdjusterKind;
use crate::frame::Frame;
use crate::port::ControlLines;
use crate::session::Family;

pub(crate) const FAMILY: Family = Family {
    kind: AdjusterKind::AvalonUpa,
    name: "Avalon UPA",
    // The reference has no stop. The controller speaks the GRBL jog dialect (`$J=G91G21`, `?`),
    // whose jog cancel is this byte; it has no effect while nothing jogs. The line end keeps a
    // controller that does not know the byte from reading it into the next command.
    stop: b"\x85\n",
    end_run: b"",
    question: "?",
    parse: |line| Frame::parse(line, false),
    acknowledges_frame: true,
    tolerance_arcmin: None,
    // The reference trusts only the position of this controller, not its state word.
    idle_ends_move: false,
    dropout_ends_move: false,
    keeps_engagement: false,
    control_lines: ControlLines::Untouched,
    reply_timeout: Duration::from_secs(1),
    boot_delay: Duration::from_millis(1500),
    reopen_delays: &[],
    max_relative_move: 10.0,
};
