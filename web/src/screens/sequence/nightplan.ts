// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// The simulated night as chart and table data; the desktop app shows the same.

import type { Schemas } from "$core/api";
import { altAz, type Night, type Position, type Site, type Span } from "../targets/logic";

type Preview = Schemas["Preview"];
type Block = Preview["blocks"][number];
type Project = Schemas["Project"];
export type Visit = Extract<Block, { kind: "visit" }>;
type Rejection = Schemas["RejectionRow"]["reason"];

/** An altitude curve: time in milliseconds and degrees. */
export type Curve = readonly (readonly [number, number])[];

const STEP = 10 * 60_000;
/** Waits shorter than this are no line of the table. */
const SHORT_WAIT = 5 * 60_000;

export const isVisit = (block: Block): block is Visit => block.kind === "visit";
export const spanOf = (block: Block): Span => ({ start: Date.parse(block.start), end: Date.parse(block.end) });

/** The targets of the plan in the order of their first visit. */
export const planned = (plan: Preview): string[] => [...new Set(plan.blocks.filter(isVisit).map((b) => b.targetId))];

/** Visits and longer waits, for the table. */
export const lines = (plan: Preview): Block[] =>
  plan.blocks.filter((b) => isVisit(b) || spanOf(b).end - spanOf(b).start >= SHORT_WAIT);

/** The time the forecast is asked for: in the morning the plan already shows the coming night. */
export const askAt = (plan: Preview): string | undefined => (plan.blocks.find(isVisit) ?? plan.blocks[0])?.start;

/** From dusk to dawn, and every visit. */
export function chartRange(plan: Preview, night: Night | null): Span | null {
  const spans = plan.blocks.filter(isVisit).map(spanOf);
  const dusk = night?.civil.falling[0];
  const dawn = night?.civil.rising.filter((r) => !dusk || r > dusk).at(-1);
  if (dusk && dawn) spans.push({ start: Date.parse(dusk), end: Date.parse(dawn) });
  if (spans.length === 0) spans.push(...plan.blocks.map(spanOf));
  if (spans.length === 0) return null;
  const range = { start: Math.min(...spans.map((s) => s.start)), end: Math.max(...spans.map((s) => s.end)) };
  return range.end > range.start ? range : null;
}

/** Linear between the samples, `null` outside. */
export function altitudeAt(curve: Curve, ms: number): number | null {
  for (let i = 1; i < curve.length; i++) {
    const [from, low] = curve[i - 1]!;
    const [to, high] = curve[i]!;
    if (ms >= from && ms <= to) return to === from ? low : low + ((ms - from) / (to - from)) * (high - low);
  }
  return null;
}

/** The parts of a curve above the horizon between two times. */
export function risen(curve: Curve, { start, end }: Span): Curve[] {
  const inside: [number, number][] = [];
  const first = altitudeAt(curve, start);
  const last = altitudeAt(curve, end);
  if (first !== null) inside.push([start, first]);
  for (const [ms, altitude] of curve) if (ms > start && ms < end) inside.push([ms, altitude]);
  if (last !== null) inside.push([end, last]);
  const parts: [number, number][][] = [[]];
  inside.forEach((point, i) => {
    const before = inside[i - 1];
    // Cut exactly at the horizon.
    if (before && before[1] >= 0 !== point[1] >= 0) {
      const at = before[0] + (before[1] / (before[1] - point[1])) * (point[0] - before[0]);
      if (point[1] >= 0) parts.push([[at, 0]]);
      else parts.at(-1)!.push([at, 0]);
    }
    if (point[1] >= 0) parts.at(-1)!.push(point);
  });
  return parts.filter((part) => part.length > 1);
}

export interface MoonFix extends Position {
  ms: number;
}

/** The Moon between a few exact positions of the daemon; it moves about half a degree an hour. */
export function moonCurve(fixes: readonly MoonFix[], site: Site, range: Span): Curve {
  const curve: [number, number][] = [];
  for (let ms = range.start; ; ms = Math.min(ms + STEP, range.end)) {
    let i = fixes.findIndex((fix) => fix.ms >= ms);
    i = Math.max(1, i < 0 ? fixes.length - 1 : i);
    const a = fixes[i - 1];
    const b = fixes[i];
    if (!a || !b) return [];
    const part = (ms - a.ms) / (b.ms - a.ms);
    const turn = ((b.raDeg - a.raDeg + 540) % 360) - 180;
    const position = { raDeg: a.raDeg + part * turn, decDeg: a.decDeg + part * (b.decDeg - a.decDeg) };
    curve.push([ms, altAz(position, site, ms).altitudeDeg]);
    if (ms >= range.end) return curve;
  }
}

/** Which targets that are switched on get no visit, each with one reason. */
export function leftOut(plan: Preview, projects: readonly Project[]): { id: string; name: string; reason: Rejection | null }[] {
  const visited = new Set(planned(plan));
  return projects
    .filter((project) => project.enabled !== false)
    .flatMap((project) =>
      project.targets
        .filter((target) => target.enabled !== false && !visited.has(target.id ?? ""))
        .map((target) => {
          const rows = plan.first.rejections.filter(
            (row) => row.projectId === project.id && (!row.targetId || row.targetId === target.id),
          );
          const reason = (rows.find((row) => !row.goalId) ?? rows[0])?.reason ?? null;
          // The first decision says why not at dusk; for the whole night these mean that other
          // targets took the time.
          const early = reason && ["visibleLater", "outscored", "twilight", "unsafe"].includes(reason.kind);
          return { id: target.id ?? "", name: target.name, reason: early ? null : reason };
        }),
    );
}

export interface Mark {
  kind: "focus" | "flip";
  ms: number;
}

/** Refocusing and meridian flips; filter changes are too many for a mark. */
export function marks(visit: Visit): Mark[] {
  return visit.events.flatMap((event): Mark[] => {
    if ("refocus" in event) return [{ kind: "focus", ms: Date.parse(event.refocus) }];
    return "meridianFlip" in event ? [{ kind: "flip", ms: Date.parse(event.meridianFlip) }] : [];
  });
}
