// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// Night reports: the course of the night as rows, and names and numbers of a report.

import type { Schemas } from "$core/api";
import type { Summary } from "../capture/logic";
import type { Span } from "../targets/logic";
import type { Curve } from "./nightplan";

export type Report = Schemas["SessionReport"];
export type Details = Schemas["NightDetails"];
export type Frame = Schemas["NightFrame"];
type Use = Schemas["NightUse"];

/** Nights in the list, the most one request returns. */
export const NIGHTS = 365;
/** Rows of a long table before it is cut. */
export const ROWS = 50;
/** Earlier nights of a target. */
export const EARLIER = 10;

/** One row of the course of the night: a target, or a use of the time without pictures. */
export interface Lane {
  /** Index of the target of an exposure row. */
  target: number | null;
  use: Use;
  seconds: number;
  /** 0 when it cannot be counted. */
  count: number;
  /** Share of the session, percent. */
  share: number;
  pieces: Span[];
}

const spanOf = ({ from, to }: { from: string; to: string }): Span => ({ start: Date.parse(from), end: Date.parse(to) });

/** From the first to the last stretch, or `null` without any. */
export function nightSpan(details: Details): Span | null {
  const [first, last] = [details.spans[0], details.spans.at(-1)];
  if (!first || !last) return null;
  const start = Date.parse(first.from);
  return { start, end: Math.max(Date.parse(last.to), start + 1000) };
}

/** Targets first, then the other uses of the time, the longest first as the daemon sorts them. */
export function lanes(report: Report, details: Details): Lane[] {
  const total = Math.max(1, details.time.reduce((sum, time) => sum + time.seconds, 0));
  const share = (seconds: number) => (100 * seconds) / total;
  const targets = report.targets.flatMap((target, index): Lane[] => {
    const pieces = details.spans.filter((s) => s.kind === "exposure" && s.target === index).map(spanOf);
    if (pieces.length === 0) return [];
    const seconds = target.exposureS;
    return [{ target: index, use: "exposure", seconds, count: target.frames, share: share(seconds), pieces }];
  });
  const others = details.time
    .filter((time) => time.kind !== "exposure" && time.seconds >= 1)
    .map(({ kind, seconds, count }): Lane => {
      const pieces = details.spans.filter((s) => s.kind === kind).map(spanOf);
      return { target: null, use: kind, seconds, count, share: share(seconds), pieces };
    });
  return [...targets, ...others];
}

/** The pieces of a row as one path of boxes, each at least one pixel wide. */
export function band(pieces: readonly Span[], range: Span, width: number, height: number): string {
  const x = (ms: number) => ((ms - range.start) / (range.end - range.start)) * width;
  const short = (value: number) => Math.round(value * 10) / 10;
  return pieces
    .map(({ start, end }) => `M${short(x(start))} 0h${short(Math.max(1, x(end) - x(start)))}v${height}H${short(x(start))}z`)
    .join("");
}

/** Altitude curves of the target and the Moon. */
export function curves(points: readonly Schemas["NightAltitude"][]): { target: Curve; moon: Curve } {
  return {
    target: points.map((p) => [Date.parse(p.at), p.targetDeg] as const),
    moon: points.flatMap((p) => (typeof p.moonDeg === "number" ? [[Date.parse(p.at), p.moonDeg] as const] : [])),
  };
}

/** A frame of the report in the form of a picture of the list, which the charts draw. */
export function toSummary(frame: Frame, index: number, report: Report): Summary {
  return {
    id: String(index),
    capturedAt: frame.at,
    type: "light",
    exposureS: frame.exposureS,
    filter: frame.filter ?? null,
    targetName: report.targets[frame.target]?.name ?? null,
    widthPx: 0,
    heightPx: 0,
    binning: 1,
    saved: true,
    stats:
      typeof frame.background === "number"
        ? { mean: frame.background, median: frame.background, stdev: 0, mad: 0, min: 0, max: 0 }
        : null,
    starCount: frame.stars ?? null,
    hfrPx: frame.hfrPx ?? null,
    fwhmPx: frame.fwhmPx ?? null,
    eccentricity: frame.eccentricity ?? null,
    guidingRmsArcsec: frame.guidingArcsec ?? null,
  };
}

/** Why a frame needs a look, as the end of a text key, or `null`. */
export function suspicion(frame: Frame): "both" | "blurred" | "fewStars" | null {
  if (frame.blurred) return frame.fewStars ? "both" : "blurred";
  return frame.fewStars ? "fewStars" : null;
}

/** Exposure of all nights through a filter; the daemon does not tell its spelling apart. */
export function allNights(totals: Readonly<Record<string, number>>, filter: string | null | undefined): number | null {
  const wanted = (filter ?? "").toLowerCase();
  return Object.entries(totals).find(([name]) => name.toLowerCase() === wanted)?.[1] ?? null;
}

const EVENTS: Record<string, string> = {
  autofocus: "event.autofocus",
  guidingLost: "event.star",
  deviceLost: "event.device",
  safetyUnsafe: "use.unsafe",
  imageSaveFailed: "event.save",
  recenterFailed: "event.recenter",
  diskLow: "event.disk",
  domeReopened: "event.dome",
  interrupted: "event.interrupted",
};

/** What the daemon puts before the cause; the translated name of the event says it already. */
const STARTS: Record<string, string> = {
  autofocus: "Autofocus failed: ",
  flip: "Meridian flip failed: ",
  guidingLost: "Guide star lost: ",
  imageSaveFailed: "A frame could not be saved: ",
  recenterFailed: "Centering after the meridian flip failed: ",
  diskLow: "Little free space for pictures: ",
};

type NightEvent = Report["timeline"][number];

/** Cause of a failure or the device, empty when the name of the event says everything. */
export function eventDetail({ kind, text }: Pick<NightEvent, "kind" | "text">): string {
  if (kind === "interrupted" || kind === "safetyUnsafe" || kind === "domeReopened" || text === "Meridian flip finished") return "";
  if (kind === "deviceLost") return text.replace(/ lost$/, "");
  const start = STARTS[kind];
  return start && text.startsWith(start) ? text.slice(start.length) : text;
}

/** End of the text key for the name of an event. */
export function eventKey(event: Pick<NightEvent, "kind" | "text">): string {
  if (event.kind === "flip") return eventDetail(event) ? "event.flipFailed" : "event.flip";
  return EVENTS[event.kind] ?? "event.error";
}

/** Name of the saved page: `night-2026-12-30-1804.html`. */
export function fileName(openedAt: string, zone: string | null): string {
  const at = new Date(openedAt);
  let text;
  try {
    // The Swedish format is the ISO one.
    text = at.toLocaleString("sv-SE", zone ? { timeZone: zone } : {});
  } catch {
    text = at.toLocaleString("sv-SE");
  }
  return `night-${text.slice(0, 16).replace(" ", "-").replace(":", "")}.html`;
}

/** The night to show after `id` is gone: the next older one, at the end the one before. */
export function neighbour<T extends { id: string }>(list: readonly T[], id: string): T | undefined {
  const at = list.findIndex((night) => night.id === id);
  return list[at + 1] ?? list[at - 1];
}
