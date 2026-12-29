// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// The settings of the profile as the desktop app shows them: `sheets.json` is written by its test
// `web_settings_are_those_of_the_desktop_app`.

import type { Schemas } from "$core/api";
import data from "./sheets.json";

export type CameraCaps = Schemas["CameraCapabilitiesDto"];

export type Editor =
  | "boolean"
  | "integer"
  | "number"
  | "text"
  | "secret"
  | "directory"
  | "fileName"
  | "horizon"
  | "json"
  | "filters"
  | "backlash";

export interface Choice {
  value: unknown;
  /** Text key. */
  name?: string;
  label?: string;
}

export interface Row {
  name: string;
  editor: Editor;
  help?: string;
  unit?: string;
  /** Text key of the unit. */
  unitText?: string;
  nullable?: boolean;
  min?: number;
  /** The value must be greater than this. */
  above?: number;
  below?: number;
  max?: number;
  default?: unknown;
  choices?: Choice[];
  /** The setting has an effect only when all of these hold. */
  when?: { pointer: string; values: unknown[]; not: boolean }[];
  /** What the camera must have. */
  need?: "gain" | "offset" | "cooler" | "readoutModes";
}

export interface Section {
  title?: string;
  rows: string[];
}

export interface Page {
  name: string;
  main: Section[];
  more: Section[];
}

const sheets = data as unknown as {
  devices: Record<Schemas["DeviceKindDto"], Page>;
  pages: Record<string, Page>;
  rows: Record<string, Row>;
  blocks: { text: string; name: string; example: string }[];
};
export const { devices, pages, rows, blocks } = sheets;

/** Value at a JSON pointer, `null` when missing. */
export function at(document: unknown, pointer: string): unknown {
  let node = document;
  for (const key of pointer.split("/").slice(1)) {
    if (typeof node !== "object" || node === null) return null;
    node = (node as Record<string, unknown>)[key];
  }
  return node ?? null;
}

const met = (need: Row["need"], camera: CameraCaps | undefined): boolean => {
  if (!need) return true;
  if (!camera) return need !== "readoutModes";
  if (need === "gain") return camera.gain.canSet;
  if (need === "offset") return camera.offset.canSet;
  if (need === "cooler") return camera.canSetTemperature;
  return camera.readoutModes.length > 1;
};

/** Whether the setting has an effect with the other settings and the connected camera. */
export function shown(pointer: string, settings: unknown, camera?: CameraCaps): boolean {
  const row = rows[pointer];
  return (
    row !== undefined &&
    met(row.need, camera) &&
    (row.when ?? []).every(({ pointer: other, values, not }) => values.includes(at(settings, other)) !== not)
  );
}

export const visible = (sections: Section[], settings: unknown, camera?: CameraCaps): Section[] =>
  sections
    .map((section) => ({ ...section, rows: section.rows.filter((p) => shown(p, settings, camera)) }))
    .filter((section) => section.rows.length > 0);

const plain = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

/** The merge patch that turns `before` into `after`; `undefined` when they are equal. */
export function difference(before: unknown, after: unknown): unknown {
  if (!plain(before) || !plain(after)) {
    return JSON.stringify(before ?? null) === JSON.stringify(after ?? null) ? undefined : (after ?? null);
  }
  const patch: Record<string, unknown> = {};
  for (const key of new Set([...Object.keys(before), ...Object.keys(after)])) {
    const change = key in after ? difference(before[key], after[key]) : null;
    if (change !== undefined) patch[key] = change;
  }
  return Object.keys(patch).length > 0 ? patch : undefined;
}

/** `value` below the keys of `pointer`. */
export function nest(pointer: string, value: unknown): Record<string, unknown> {
  return pointer
    .split("/")
    .slice(1)
    .reduceRight<unknown>((inner, key) => ({ [key]: inner }), value) as Record<string, unknown>;
}

/** An example of the file name that `template` gives. */
export function exampleName(template: string, pointer: string, format: unknown): string {
  const kind = pointer.split("/").at(-1) ?? "light";
  let name = template.replaceAll("{type}", kind.toUpperCase());
  for (const block of blocks) name = name.replaceAll(block.text, block.example);
  name = name
    .replaceAll("{exposureS}", "180.00")
    .replaceAll("{frame}", "42")
    .replaceAll("{date}", "2026-12-22")
    .replaceAll("{time}", "23-40-05");
  return `${name}.${format === "xisf" || format === "tiff" ? format : "fits"}`;
}

export interface HorizonPoint {
  azimuthDeg: number;
  altitudeDeg: number;
}

/** One point per line: azimuth and altitude, `#` starts a comment. A number is the line that is wrong. */
export function parseHorizon(text: string): HorizonPoint[] | number {
  const points: HorizonPoint[] = [];
  for (const [index, line] of text.split("\n").entries()) {
    if (!line.trim() || line.trim().startsWith("#")) continue;
    const numbers = line.trim().split(/\s+/).map((n) => Number(n.replace(",", ".")));
    const [azimuthDeg, altitudeDeg] = numbers;
    if (numbers.length !== 2 || azimuthDeg === undefined || altitudeDeg === undefined) return index + 1;
    if (!(azimuthDeg >= 0 && azimuthDeg <= 360 && altitudeDeg >= -90 && altitudeDeg <= 90)) return index + 1;
    points.push({ azimuthDeg, altitudeDeg });
  }
  return points;
}
