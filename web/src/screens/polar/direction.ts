// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// Which way to turn the mount for a signed polar alignment error (docs/API.md 9.3, the same
// mapping as `altitude_move` and `azimuth_move` of the desktop GUI).

export type Arrow = "left" | "right" | "up" | "down";

export interface Move {
  arrow: Arrow;
  /** Compass direction of a left or right move. */
  compass?: "west" | "east";
}

/** Errors that display as 0.0 need no move. */
const NONE = 0.05;

/** A positive error asks for a move left (west in the north, east in the south). */
export function azimuthMove(arcmin: number, northern: boolean): Move | null {
  if (!Number.isFinite(arcmin) || Math.abs(arcmin) < NONE) return null;
  const left = arcmin > 0;
  return { arrow: left ? "left" : "right", compass: left === northern ? "west" : "east" };
}

/** A positive error asks for a move down in the north and up in the south. */
export function altitudeMove(arcmin: number, northern: boolean): Move | null {
  if (!Number.isFinite(arcmin) || Math.abs(arcmin) < NONE) return null;
  return { arrow: arcmin > 0 === northern ? "down" : "up" };
}
