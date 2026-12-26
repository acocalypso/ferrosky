// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// Pure parts of the atlas: zoom, framing geometry, site time, tonight's best and the target of a
// sequence.

import type { Schemas } from "$core/api";
import { altAz, horizonAt, type Night, type Position, type Site } from "../targets/logic";

const RAD = Math.PI / 180;
const wrap = (deg: number) => ((deg % 360) + 360) % 360;

/** Pixels per CSS pixel of the map: sharp on a phone, affordable in a large window. */
export function pixelCap(width: number, height: number): number {
  return Math.max(1, Math.min(2, Math.sqrt(2.6e6 / Math.max(1, width * height))));
}

/**
 * The field that shows an object well, or `null` when the current one does. The same rule as the
 * desktop app: room around the object and around the camera's field.
 */
export function wantedFov(sizeArcmin: number | null, cameraDeg: number | null, fovDeg: number): number | null {
  const size = (sizeArcmin ?? 0) / 60;
  const wanted = Math.min(60, Math.max(0.5, size * 3, (cameraDeg ?? 0) * 2));
  return fovDeg > 2 * wanted || fovDeg < size ? wanted : null;
}

/** The faintest stars to draw when the user leaves it to the field: fewer in a wide view. */
export const autoStarLimit = (fovDeg: number): number => (fovDeg > 90 ? 5 : fovDeg > 50 ? 5.7 : 6.5);

export interface Facet {
  key: string;
  count: number;
  /** The name in the catalogue. */
  name: string;
}

/** The values of a property with their number, the most frequent first. */
export function facets<T>(objects: readonly T[], keys: (object: T) => readonly string[], name: (object: T, key: string) => string): Facet[] {
  const found = new Map<string, Facet>();
  for (const object of objects) {
    for (const key of keys(object)) {
      const facet = found.get(key);
      if (facet) facet.count++;
      else found.set(key, { key, count: 1, name: name(object, key) });
    }
  }
  return [...found.values()].sort((a, b) => b.count - a.count || a.name.localeCompare(b.name));
}

/** `chosen` (`null` is all) with one value switched, and `null` again when all are chosen. */
export function toggled(chosen: readonly string[] | null, all: readonly string[], key: string): string[] | null {
  const now = new Set(chosen ?? all);
  if (!now.delete(key)) now.add(key);
  return all.every((each) => now.has(each)) ? null : all.filter((each) => now.has(each));
}

// ---- Framing ----

export interface FieldSize {
  widthDeg: number;
  heightDeg: number;
}

export interface MosaicShape {
  columns: number;
  rows: number;
  /** Fraction. */
  overlap: number;
}

/** A position `x` to the right and `y` up in a camera turned by `rotationDeg`, in tangent degrees. */
export function cameraPoint(center: Position, rotationDeg: number, x: number, y: number): Position {
  const sin = Math.sin(rotationDeg * RAD);
  const cos = Math.cos(rotationDeg * RAD);
  // North through east: at 0 degrees the top points north and the right edge west.
  const east = (-x * cos + y * sin) * RAD;
  const north = (x * sin + y * cos) * RAD;
  const dec = center.decDeg * RAD;
  const depth = Math.cos(dec) - north * Math.sin(dec);
  return {
    raDeg: wrap(center.raDeg + Math.atan2(east, depth) / RAD),
    decDeg: Math.atan2(Math.sin(dec) + north * Math.cos(dec), Math.hypot(east, depth)) / RAD,
  };
}

const tangent = (deg: number) => (2 * Math.tan((deg * RAD) / 2)) / RAD;

/** The outline of a camera field, closed, starting at the top left; `steps` points per edge. */
export function outline(center: Position, field: FieldSize, rotationDeg: number, steps = 4): Position[] {
  const w = tangent(field.widthDeg) / 2;
  const h = tangent(field.heightDeg) / 2;
  const corners: [number, number][] = [[-w, h], [w, h], [w, -h], [-w, -h]];
  return corners.flatMap(([x, y], i) => {
    const [nextX, nextY] = corners[(i + 1) % 4] as [number, number];
    return Array.from({ length: steps }, (_, s) =>
      cameraPoint(center, rotationDeg, x + ((nextX - x) * s) / steps, y + ((nextY - y) * s) / steps),
    );
  });
}

/** Panel centres in rows from the top left, like the mosaic of the daemon. */
export function panels(center: Position, field: FieldSize, rotationDeg: number, mosaic: MosaicShape): Position[] {
  const stepX = tangent(field.widthDeg) * (1 - mosaic.overlap);
  const stepY = tangent(field.heightDeg) * (1 - mosaic.overlap);
  const out: Position[] = [];
  for (let row = 0; row < mosaic.rows; row++) {
    for (let column = 0; column < mosaic.columns; column++) {
      out.push(cameraPoint(center, rotationDeg, (column - (mosaic.columns - 1) / 2) * stepX, ((mosaic.rows - 1) / 2 - row) * stepY));
    }
  }
  return out;
}

/** The whole field of a mosaic. */
export const mosaicSize = (field: FieldSize, mosaic: MosaicShape): FieldSize => ({
  widthDeg: field.widthDeg * (1 + (mosaic.columns - 1) * (1 - mosaic.overlap)),
  heightDeg: field.heightDeg * (1 + (mosaic.rows - 1) * (1 - mosaic.overlap)),
});

// ---- Time of the site ----

/** Date (`2026-12-26`) and time (`21:30`) on the clock of a zone, as inputs want them. */
export function wallClock(ms: number, zone: string | null): { date: string; time: string } {
  const options: Intl.DateTimeFormatOptions = {
    year: "numeric", month: "2-digit", day: "2-digit", hour: "2-digit", minute: "2-digit", hourCycle: "h23",
  };
  let format: Intl.DateTimeFormat;
  try {
    format = new Intl.DateTimeFormat("en-GB", { ...options, ...(zone ? { timeZone: zone } : {}) });
  } catch {
    format = new Intl.DateTimeFormat("en-GB", options);
  }
  const part = Object.fromEntries(format.formatToParts(ms).map((p) => [p.type, p.value]));
  return { date: `${part.year}-${part.month}-${part.day}`, time: `${part.hour}:${part.minute}` };
}

/** The instant of a wall clock reading, or `null` when it is not one. */
export function fromWallClock(date: string, time: string, zone: string | null): number | null {
  const asUtc = Date.parse(`${date}T${time.slice(0, 5)}:00Z`);
  if (!Number.isFinite(asUtc)) return null;
  let ms = asUtc;
  // Twice, because the offset at the first guess may be the one before a clock change.
  for (let i = 0; i < 2; i++) {
    const shown = wallClock(ms, zone);
    ms += asUtc - Date.parse(`${shown.date}T${shown.time}:00Z`);
  }
  return ms;
}

// ---- Rise and set ----

/** What a forecast without rise and set means. */
export function always(forecast: Schemas["CatalogVisibility"]): "circumpolar" | "never" | null {
  if (forecast.rise || forecast.set || forecast.curve.length === 0) return null;
  const up = forecast.curve.filter((s) => s.altitudeDeg > s.horizonDeg).length;
  return up === forecast.curve.length ? "circumpolar" : up === 0 ? "never" : null;
}

// ---- Tonight ----

export interface DeepSky extends Position {
  id: string;
  name: string;
  type: string;
  typeCode?: string;
  mag?: number;
  catalogueGroups?: string[];
  shape?: { majorArcmin?: number };
}

export interface Best {
  object: DeepSky;
  altitudeDeg: number;
  at: number;
}

export type TonightResult = { state: "ok"; twilight: boolean; items: Best[] } | { state: "bright" | "low" };

const MIN_ALTITUDE = 30;

/** How much an object is worth a look: known, bright and large. */
function appeal(object: DeepSky): number {
  const known = object.catalogueGroups?.includes("messier") ? 2 : /^C\d+$/.test(object.id) ? 1.2 : 0;
  const named = object.name && object.name !== object.id && !/^(NGC|IC)\s*\d/.test(object.name) ? 1 : 0;
  const bright = object.mag === undefined ? 0 : Math.max(0, 11 - object.mag) / 4;
  const size = Math.min(2, Math.log10(Math.max(1, object.shape?.majorArcmin ?? 1)));
  return known + named + bright + size;
}

/**
 * The best deep-sky objects of a night: known, bright and large ones that stand high while it is
 * dark. Without astronomical darkness the nautical one counts; without that the night is too
 * bright.
 */
export function bestTonight(objects: readonly DeepSky[], night: Night, site: Site, limit = 40): TonightResult {
  let spans = night.darkWindows.map((w) => [Date.parse(w.start), Date.parse(w.end)] as const);
  const twilight = spans.length === 0;
  if (twilight) {
    const from = night.nautical.falling[0];
    const to = night.nautical.rising.find((r) => from && Date.parse(r) > Date.parse(from));
    if (!from || !to) return { state: "bright" };
    spans = [[Date.parse(from), Date.parse(to)]];
  }
  const times = spans.flatMap(([start, end]) => {
    const steps = Math.max(1, Math.ceil((end - start) / 1_800_000));
    return Array.from({ length: steps + 1 }, (_, i) => start + ((end - start) * i) / steps);
  });
  const highest = 90 - MIN_ALTITUDE;
  const found: (Best & { score: number })[] = [];
  for (const object of objects) {
    // Never high enough at this latitude.
    if (Math.abs(object.decDeg - site.latitudeDeg) > highest) continue;
    const worth = appeal(object);
    if (worth < 1.5) continue;
    let best: Best | null = null;
    for (const at of times) {
      const { altitudeDeg, azimuthDeg } = altAz(object, site, at);
      if (altitudeDeg < MIN_ALTITUDE || altitudeDeg <= horizonAt(site.horizon, azimuthDeg)) continue;
      if (!best || altitudeDeg > best.altitudeDeg) best = { object, altitudeDeg, at };
    }
    if (best) found.push({ ...best, score: worth + Math.min(best.altitudeDeg, 70) / 35 });
  }
  if (found.length === 0) return { state: "low" };
  found.sort((a, b) => b.score - a.score);
  return { state: "ok", twilight, items: found.slice(0, limit) };
}

// ---- Constellation lines ----

export interface Lines {
  vertices: Record<string, [number, number]>;
  constellations: { iau: string; name: string; lines: number[][] }[];
}

/** The line figures of an installed constellation pack. */
export function lineFigures(objects: readonly Record<string, unknown>[]): Lines {
  const out: Lines = { vertices: {}, constellations: [] };
  for (const { iau, name, lines, vertices } of objects) {
    if (typeof iau !== "string" || !Array.isArray(lines) || typeof vertices !== "object" || !vertices) continue;
    Object.assign(out.vertices, vertices);
    out.constellations.push({ iau, name: String(name ?? iau), lines: lines as number[][] });
  }
  return out;
}

// ---- The target of a sequence ----

type Node = Schemas["Node"];

const TARGET = "container.deepSkyObject";
const rotates = (kind: string | undefined) => kind === "plateSolve.centerAndRotate" || kind === "plateSolve.solveAndRotate";

export function findNode(node: Node, id: string): Node | null {
  if (node.id === id) return node;
  for (const child of node.items ?? []) {
    const found = findNode(child, id);
    if (found) return found;
  }
  return null;
}

/** The steps of a target block, without those of target blocks inside it. */
function* steps(block: Node): Generator<Node> {
  for (const item of block.items ?? []) {
    if (item.kind === TARGET) continue;
    yield item;
    yield* steps(item);
  }
}

export interface SequenceTarget {
  name: string;
  position: Position | null;
  rotationDeg: number | null;
}

/** Name, position and camera angle of a target block; `null` for another step. */
export function readTarget(node: Node): SequenceTarget | null {
  if (node.kind !== TARGET) return null;
  const at = node.params?.target as { raDeg?: unknown; decDeg?: unknown } | undefined;
  const raDeg = at?.raDeg;
  const decDeg = at?.decDeg;
  const valid = typeof raDeg === "number" && typeof decDeg === "number" && raDeg >= 0 && raDeg < 360 && Math.abs(decDeg) <= 90;
  let rotationDeg: number | null = null;
  for (const step of steps(node)) {
    const angle = step.params?.positionAngleDeg;
    if (rotates(step.kind) && typeof angle === "number") {
      rotationDeg = angle;
      break;
    }
  }
  return {
    name: typeof node.params?.name === "string" ? node.params.name : "",
    position: valid ? { raDeg, decDeg } : null,
    rotationDeg,
  };
}

/**
 * A target block pointed at another place, like the desktop app does it: name, position and the
 * angle of the steps that rotate. A plain centring becomes one that rotates when an angle is
 * wanted. Everything else stays.
 */
export function retarget(block: Node, goal: Position & { name: string }, rotationDeg: number | null): Node {
  const updated = structuredClone(block);
  const before = JSON.stringify(block.params?.target);
  let convert = rotationDeg !== null && ![...steps(updated)].some((step) => rotates(step.kind));
  for (const step of steps(updated)) {
    // A step with its own copy of the old position would still point there.
    if (before !== undefined && step.params && JSON.stringify(step.params.target) === before) delete step.params.target;
    if (convert && step.kind === "plateSolve.center") {
      step.kind = "plateSolve.centerAndRotate";
      convert = false;
    }
    if (rotationDeg !== null && rotates(step.kind)) step.params = { ...step.params, positionAngleDeg: rotationDeg };
  }
  updated.params = {
    ...updated.params,
    name: goal.name,
    target: { raDeg: goal.raDeg, decDeg: goal.decDeg, epoch: "j2000" },
  };
  return updated;
}
