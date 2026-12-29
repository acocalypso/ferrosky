// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

/** A lean below this needs no levelling, in degrees. */
export const LEVEL_DEG = 0.1;
/** Smallest range of azimuth the daemon measures. */
export const LEAST_SPAN_DEG = 40;

const SIDES = ["North", "NorthEast", "East", "SouthEast", "South", "SouthWest", "West", "NorthWest"] as const;

/** One of the eight directions, as the end of a text key. */
export function side(azimuthDeg: number): (typeof SIDES)[number] {
  return SIDES[Math.floor((((azimuthDeg + 22.5) % 360) + 360) % 360 / 45) % 8] ?? "North";
}

/** Whether the range is too small, clockwise from the first to the last azimuth. */
export function spanTooSmall(from: number, to: number): boolean {
  return Math.abs(to - from) < 360 && (((to - from) % 360) + 360) % 360 < LEAST_SPAN_DEG;
}
