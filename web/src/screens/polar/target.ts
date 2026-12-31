// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// Where the axis points around the pole: the rings and the place of a measurement on them.

import { formatNumber } from "$core/format";
import { altitudeMove, azimuthMove } from "./direction";
import type { Measurement } from "./model";

/** Rings in arcminutes. They sit at equal distances, so the last arcminute stays visible. */
export const RINGS = [1, 5, 15, 60] as const;

/** Distance from the centre, 0 to 1, for an error in arcminutes. */
export function radius(arcmin: number): number {
  let from = 0;
  for (const [index, to] of RINGS.entries()) {
    if (arcmin <= to) return (index + (arcmin - from) / (to - from)) / RINGS.length;
    from = to;
  }
  return 1;
}

export interface Place {
  x: number;
  y: number;
}

/**
 * Where a measurement sits, with the pole at 0, 0 and the outer ring at 1. Following the arrows
 * leads to the centre.
 */
export function place(m: Measurement): Place | null {
  const azimuth = m.azimuthErrorArcmin;
  const altitude = m.altitudeErrorArcmin;
  if (azimuth == null || altitude == null) return null;
  const right = azimuthMove(azimuth, m.northern)?.arrow === "right";
  const down = altitudeMove(altitude, m.northern)?.arrow === "down";
  const x = Math.abs(azimuth) * (right ? -1 : 1);
  const y = Math.abs(altitude) * (down ? -1 : 1);
  const length = Math.hypot(x, y);
  if (length === 0) return { x: 0, y: 0 };
  const scale = radius(length) / length;
  return { x: x * scale, y: y * scale };
}

/** An error as people read it at the mount: 26″, 2′ 20″, 1′ or 1° 12′. */
export function angle(arcmin: number | null | undefined): string {
  if (arcmin == null || !Number.isFinite(arcmin)) return "—";
  const seconds = Math.round(Math.abs(arcmin) * 60);
  if (seconds < 60) return `${formatNumber(seconds)}″`;
  const parts = (small: number, unit: string, part: string) =>
    `${formatNumber(Math.floor(small / 60))}${unit}${small % 60 ? ` ${formatNumber(small % 60)}${part}` : ""}`;
  return seconds < 3600 ? parts(seconds, "′", "″") : parts(Math.round(seconds / 60), "°", "′");
}
