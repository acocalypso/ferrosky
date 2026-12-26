// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// What one turn of an adjustment knob does, learned from the error before and after turning it
// (the same rules as `knobs.rs` of the desktop GUI).

export type Axis = "azimuth" | "altitude";

/** Less movement than this, in arcminutes, is not told from the scatter of the measurements. */
export const LEAST_ARCMIN = 2;

export interface Knob {
  arcminPerTurn: number;
  /** Direction of the mount for a clockwise turn. */
  clockwise: "left" | "right" | "up" | "down";
}

/** The knob after `turns` clockwise turns changed the error, or `null` when it hardly moved. */
export function learn(axis: Axis, before: number, after: number, turns: number, northern: boolean): Knob | null {
  const moved = after - before;
  if (!(turns > 0) || !(Math.abs(moved) >= LEAST_ARCMIN)) return null;
  // A positive azimuth error asks for a move left, so a move left makes it smaller. A positive
  // altitude error asks for a move down in the north and up in the south.
  const clockwise = axis === "azimuth" ? (moved < 0 ? "left" : "right") : moved < 0 === northern ? "down" : "up";
  return { arcminPerTurn: Math.round((Math.abs(moved) / turns) * 100) / 100, clockwise };
}

/** The settings patch that stores a knob. */
export const knobPatch = (axis: Axis, knob: Knob) => ({
  telescope: { [`${axis}KnobArcminPerTurn`]: knob.arcminPerTurn, [`${axis}KnobClockwise`]: knob.clockwise },
});

/** Turns shorter than this need no hand on the knob. */
const NONE = 0.02;

/** Amount and direction of the turns that are left, or `null` when there is nothing to turn. */
export function turnsLeft(turns: number | null | undefined): { amount: number; clockwise: boolean } | null {
  if (turns == null || !Number.isFinite(turns) || Math.abs(turns) < NONE) return null;
  return { amount: Math.abs(turns), clockwise: turns > 0 };
}
