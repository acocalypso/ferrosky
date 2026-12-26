// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) the N.I.N.A. Three Point Polar Alignment contributors
// Ported-From: nina.plugin.polaralignment@e5afbf54 NINA.Plugins.PolarAlignment.Test/AutoFinishGateTest.cs

use ferrosky_polar::workflow::auto_finish::AutoFinishGate;

#[test]
fn single_below_tolerance_solve_does_not_finish() {
    let mut gate = AutoFinishGate::new(2);
    assert!(!gate.register(true));
    assert_eq!(gate.consecutive(), 1);
}

#[test]
fn two_consecutive_below_tolerance_solves_finish() {
    let mut gate = AutoFinishGate::new(2);
    assert!(!gate.register(true));
    assert!(gate.register(true));
}

#[test]
fn above_tolerance_solve_resets_pending_confirmation() {
    let mut gate = AutoFinishGate::new(2);
    assert!(!gate.register(true));
    assert!(!gate.register(false));
    assert_eq!(gate.consecutive(), 0);
    assert!(!gate.register(true));
    assert!(gate.register(true));
}

#[test]
fn pending_confirmation_is_reported_for_holding_corrections() {
    let mut gate = AutoFinishGate::new(2);
    assert_eq!(gate.consecutive(), 0);
    gate.register(true);
    assert!(gate.consecutive() > 0);
}

#[test]
fn required_consecutive_of_one_finishes_immediately() {
    let mut gate = AutoFinishGate::new(1);
    assert!(gate.register(true));
}
