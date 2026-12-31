// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// Course of the night: which pictures belong to it, their values and the chart geometry.

import type { Schemas } from "$core/api";
import { formatDuration, formatNumber, formatTime } from "$core/format";
import type { Summary } from "./logic";

export const VALUES = ["hfr", "stars", "background", "guiding"] as const;
export type Value = (typeof VALUES)[number];

export function valueOf(value: Value, image: Summary): number | null {
  switch (value) {
    case "hfr":
      return image.hfrPx ?? null;
    case "stars":
      return image.starCount ?? null;
    case "background":
      return image.stats?.median ?? null;
    case "guiding":
      return image.guidingRmsArcsec ?? null;
  }
}

export function valueText(value: Value, number: number): string {
  switch (value) {
    case "hfr":
      return `${formatNumber(number, 2)} px`;
    case "stars":
      return formatNumber(number, 0);
    case "background":
      return `${formatNumber(number, 0)} ADU`;
    case "guiding":
      return `${formatNumber(number, 2)}″`;
  }
}

/** The local noon before `at`: the start of its night. */
export function nightStart(at: Date): Date {
  const noon = new Date(at);
  noon.setHours(12, 0, 0, 0);
  if (at.getHours() < 12) noon.setDate(noon.getDate() - 1);
  return noon;
}

/** Pages of 500 pictures: a night of 20 s exposures. */
const PAGES = 4;

/** The light frames of the newest night, oldest first. */
export async function loadNight(
  page: (cursor: string | undefined) => Promise<Schemas["Page_ImageSummary"]>,
): Promise<Summary[]> {
  const items: Summary[] = [];
  let cursor: string | undefined;
  for (let n = 0; n < PAGES; n += 1) {
    const next = await page(cursor);
    const newest = items[0] ?? next.items[0];
    if (!newest) break;
    const start = nightStart(new Date(newest.capturedAt)).getTime();
    const wanted = next.items.filter((image) => Date.parse(image.capturedAt) >= start);
    items.push(...wanted);
    cursor = next.nextCursor ?? undefined;
    if (!cursor || wanted.length < next.items.length) break;
  }
  return items.reverse();
}

/** Filter names in the order of their first picture; an empty name means no filter. */
export const filtersOf = (items: readonly Summary[]): string[] => [
  ...new Set(items.map((image) => image.filter ?? "")),
];

/** One shape per filter: at night all colours are red. */
const MARKERS: readonly ((x: number, y: number) => string)[] = [
  (x, y) => `M${x - 4} ${y}a4 4 0 1 0 8 0a4 4 0 1 0 -8 0`,
  (x, y) => `M${x} ${y - 5}l5 5l-5 5l-5 -5z`,
  (x, y) => `M${x - 3.5} ${y - 3.5}h7v7h-7z`,
  (x, y) => `M${x} ${y - 5}l5 9h-10z`,
  (x, y) => `M${x - 4} ${y - 4}l8 8m0 -8l-8 8`,
  (x, y) => `M${x} ${y + 5}l5 -9h-10z`,
  (x, y) => `M${x - 5} ${y}h10m-5 -5v10`,
  (x, y) => `M${x - 5} ${y}h10m-7.5 -4.3l5 8.6m0 -8.6l-5 8.6`,
];

const COLORS = ["chart-1", "chart-2", "chart-3", "warning"];

/** Colour and shape of the filter at `index`. */
export function look(index: number): { color: string; marker: (x: number, y: number) => string } {
  return {
    color: `var(--color-${COLORS[index % COLORS.length]})`,
    marker: MARKERS[index % MARKERS.length]!,
  };
}

/** Round numbers inside the range, at most `count` + 1 of them, and with 5 or more at least two. */
export function ticks(low: number, high: number, count: number): number[] {
  const rough = (high - low) / count;
  if (!(rough > 0)) return [low];
  const power = 10 ** Math.floor(Math.log10(rough));
  const step = [1, 2, 5, 10].map((n) => n * power).find((n) => n >= rough) ?? rough;
  const result = [];
  // Counting steps instead of adding them keeps 0.3 from becoming 0.30000000000000004.
  for (let n = Math.ceil(low / step); n * step <= high; n += 1) result.push(Number((n * step).toPrecision(12)));
  return result;
}

const MINUTE = 60_000;
const STEPS_MIN = [1, 5, 10, 30, 60, 120, 180, 360];

/** Milliseconds from the local time to UTC, in `zone` or the browser's zone. */
function utcShift(at: number, zone: string | null): number {
  if (zone) {
    try {
      // The Swedish format is the ISO one.
      const local = new Date(at).toLocaleString("sv-SE", { timeZone: zone });
      return Math.floor(at / 1000) * 1000 - Date.parse(`${local.replace(" ", "T")}Z`);
    } catch {
      // An unknown zone name falls back to the browser's zone.
    }
  }
  return new Date(at).getTimezoneOffset() * MINUTE;
}

/** Full local hours and minutes inside the range, at most `count` + 1 of them. */
export function timeTicks(low: number, high: number, count: number, zone: string | null = null): number[] {
  const step = (STEPS_MIN.find((n) => (high - low) / (n * MINUTE) <= count) ?? 720) * MINUTE;
  const shift = utcShift(low, zone);
  const result = [];
  for (let at = Math.ceil((low - shift) / step) * step + shift; at <= high; at += step) result.push(at);
  return result;
}

/** Range of the numbers with some room; at least 10 % of the value, so that noise looks like noise. */
export function range(numbers: readonly number[]): [low: number, high: number] {
  let low = Infinity;
  let high = -Infinity;
  for (const number of numbers) {
    low = Math.min(low, number);
    high = Math.max(high, number);
  }
  const span = high - low;
  const room = Math.max(span * 0.08, (Math.abs(high) * 0.1 - span) / 2) || 1;
  return [low - room, high + room];
}

/** One line with everything known about a picture. */
export function describe(image: Summary, name: (value: Value) => string, zone: string | null = null): string {
  const parts = [formatTime(image.capturedAt, zone), image.targetName, image.filter, formatDuration(image.exposureS)];
  for (const value of VALUES) {
    const number = valueOf(value, image);
    if (number !== null) parts.push(`${name(value)} ${valueText(value, number)}`);
  }
  return parts.filter(Boolean).join(", ");
}
