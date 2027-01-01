// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

/*
 * The areas of the web interface and their lazily loaded screens.
 *
 * Contract for a screen agent: replace `screens/<area>/index.svelte` (and add files beside it).
 * The default export is a component without props; export nothing else. The shell already shows
 * the area name as the only `h1`, so start headings at `h2`. Sub-routes belong to the area:
 * read `route.segments` (`segments[0]` is the area) and use `navigate("/<area>/...")`. Texts go
 * into `locales/{en,de}/<area>.json` with keys `<area>.*`. The screen stays mounted while the
 * daemon is offline, so keep showing the last data. No change to the shell is needed.
 */
import type { Component } from "svelte";
import type { IconName } from "$ui";

export const AREAS = [
  "home",
  "equipment",
  "capture",
  "guiding",
  "polar",
  "focus",
  "sequence",
  "targets",
  "atlas",
  "system",
] as const;

/** `plugin` is the own page of a plugin (`#/plugin/<id>`); its entries come from the running plugins. */
export type Area = (typeof AREAS)[number] | "plugin";

export const ICONS: Record<Area, IconName> = {
  home: "home",
  equipment: "connect",
  capture: "camera",
  guiding: "guider",
  polar: "mount",
  focus: "focuser",
  sequence: "sequence",
  targets: "target",
  atlas: "atlas",
  system: "info",
  plugin: "plugin",
};

/** Areas that use the whole space below the status bar and scroll inside themselves. */
export const FILLS: readonly Area[] = ["atlas"];

/** The areas of the phone's bottom bar; the rest are behind "More". */
export const PRIMARY: readonly Area[] = ["home", "equipment", "capture", "sequence"];

const screens = import.meta.glob<{ default: Component }>("../screens/*/index.svelte");
const loading = new Map<Area, Promise<Component>>();

export function areaOf(segment: string | undefined): Area | null {
  if (segment === undefined) return "home";
  if (segment === "plugin") return segment;
  return AREAS.find((area) => area === segment) ?? null;
}

const JOB_AREAS: Record<string, Area> = {
  camera: "capture",
  imaging: "capture",
  livestack: "capture",
  autofocus: "focus",
  focuser: "focus",
  guider: "guiding",
  polar: "polar",
  polarAdjuster: "polar",
  sequence: "sequence",
  observatory: "targets",
  mount: "equipment",
  dome: "equipment",
  rotator: "equipment",
  filterWheel: "equipment",
  device: "equipment",
};

/** The area that shows a job of this kind (`mount.slew`), or the job list. */
export function areaOfJob(kind: string): Area {
  return JOB_AREAS[kind.split(".", 1)[0] ?? ""] ?? "system";
}

/** The screen of an area; a failed download is tried again on the next call. */
export function screen(area: Area): Promise<Component> {
  let promise = loading.get(area);
  if (!promise) {
    const load = screens[`../screens/${area}/index.svelte`];
    promise = load
      ? load().then((module) => module.default)
      : Promise.reject(new Error(`no screen for ${area}`));
    promise.catch(() => loading.delete(area));
    loading.set(area, promise);
  }
  return promise;
}
