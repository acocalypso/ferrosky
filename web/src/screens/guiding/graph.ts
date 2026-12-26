// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// Guide steps of the error graph: a bounded buffer and the series drawn from it.

import type { Schemas } from "$core/api";

export type Step = Schemas["GuideStepDto"];
export type Unit = "arcsec" | "px";

/** The most steps the daemon hands out, and the most the page keeps. */
export const MAX_STEPS = 2000;

/** `step` added to `steps`, or `steps` itself when it is already known. */
export function append(steps: readonly Step[], step: Step): readonly Step[] {
  const last = steps.at(-1);
  if (last && step.seq <= last.seq) return steps;
  const next = steps.length >= MAX_STEPS ? steps.slice(steps.length - MAX_STEPS + 1) : steps.slice();
  next.push(step);
  return next;
}

export interface Series {
  /** Seconds since the epoch. */
  x: number[];
  ra: (number | null)[];
  dec: (number | null)[];
}

const time = (step: Step) => Date.parse(step.at) / 1000;

/** A pause longer than this is a gap: several times the usual distance of two steps. */
export function gapAfterS(steps: readonly Step[]): number {
  const gaps = steps.slice(-50).flatMap((step, i, all) => (i ? [time(step) - time(all[i - 1] as Step)] : []));
  const median = gaps.sort((a, b) => a - b)[Math.floor(gaps.length / 2)] ?? 0;
  return Math.max(6, median * 3);
}

/** RA and Dec errors of the last `rangeS` seconds (all when 0), with `null` where data is missing. */
export function series(steps: readonly Step[], unit: Unit, rangeS: number): Series {
  const out: Series = { x: [], ra: [], dec: [] };
  const last = steps.at(-1);
  if (!last) return out;
  const from = rangeS > 0 ? time(last) - rangeS : -Infinity;
  const limit = gapAfterS(steps);
  let before: number | null = null;
  for (const step of steps) {
    const at = time(step);
    if (at < from) continue;
    if (before !== null && at - before > limit) {
      out.x.push((at + before) / 2);
      out.ra.push(null);
      out.dec.push(null);
    }
    before = at;
    out.x.push(at);
    out.ra.push(unit === "px" ? step.raDistanceRaw : (step.raArcsec ?? null));
    out.dec.push(unit === "px" ? step.decDistanceRaw : (step.decArcsec ?? null));
  }
  return out;
}

const LIMITS = [0.5, 1, 2, 4, 8, 16, 32, 64, 128];

/** A symmetric y range: the chosen one, or the smallest step that holds every value. */
export function yRange(data: Series, fixed: number): [number, number] {
  let max = fixed;
  if (max <= 0) {
    let peak = 0;
    for (const value of [...data.ra, ...data.dec]) peak = Math.max(peak, Math.abs(value ?? 0));
    max = LIMITS.find((limit) => limit >= peak * 1.1) ?? Math.ceil(peak);
  }
  return [-max, max];
}

/** The side of a raw star crop and its pixels scaled to 0..255 (square root stretch). */
export function starPixels(buffer: ArrayBuffer): { side: number; grey: Uint8Array } | null {
  const wide = Math.sqrt(buffer.byteLength / 2);
  const side = Number.isInteger(wide) ? wide : Math.sqrt(buffer.byteLength);
  if (!Number.isInteger(side) || side === 0) return null;
  const values = Number.isInteger(wide) ? new DataView(buffer) : null;
  const pixels = new Float64Array(side * side);
  let min = Infinity;
  let max = -Infinity;
  for (let i = 0; i < pixels.length; i += 1) {
    const value = values ? values.getUint16(i * 2, true) : new Uint8Array(buffer)[i] as number;
    pixels[i] = value;
    min = Math.min(min, value);
    max = Math.max(max, value);
  }
  const range = max - min || 1;
  return { side, grey: Uint8Array.from(pixels, (v) => Math.round(Math.sqrt((v - min) / range) * 255)) };
}
