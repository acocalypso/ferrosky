// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// Device slots: names on the wire and in URLs, connect order, small conversions.
import type { Schemas } from "$core/api";
import { t } from "$core/i18n.svelte";
import type { IconName } from "$ui";

export type Kind = Schemas["DeviceKindDto"];

/** Overview order: what is used most comes first. */
export const KINDS: readonly Kind[] = [
  "mount",
  "camera",
  "guideCamera",
  "focuser",
  "filterWheel",
  "guider",
  "rotator",
  "dome",
  "flatDevice",
  "switch",
  "weather",
  "safetyMonitor",
];

/** The daemon's dependency order (CONNECT_ORDER in equipment_profile.rs). */
export const CONNECT_ORDER: readonly Kind[] = [
  "safetyMonitor",
  "weather",
  "switch",
  "dome",
  "mount",
  "rotator",
  "focuser",
  "filterWheel",
  "flatDevice",
  "camera",
  "guideCamera",
  "guider",
];

export const ICON: Record<Kind, IconName> = {
  camera: "camera",
  guideCamera: "camera",
  mount: "mount",
  focuser: "focuser",
  filterWheel: "filter-wheel",
  rotator: "rotator",
  dome: "dome",
  flatDevice: "flat-panel",
  guider: "guider",
  safetyMonitor: "safety",
  switch: "switch",
  weather: "weather",
};

/** The URL segment of a kind: `guideCamera` is `guide-camera`. */
export const pathOf = (kind: Kind): string => kind.replace(/[A-Z]/g, (c) => `-${c.toLowerCase()}`);

export const GUIDER_SOURCES = ["internal", "phd2", "direct", "mgen2", "mgen3", "simulator"] as const;

/** `guider:phd2` to `phd2`. */
export function guiderSource(id: string | null | undefined): (typeof GUIDER_SOURCES)[number] | null {
  return GUIDER_SOURCES.find((source) => id === `guider:${source}`) ?? null;
}

/** The rate presets of the desktop GUI; `null` is the fastest the mount reports. */
export const RATES: readonly (number | null)[] = [2, 16, 64, null];
export const SIDEREAL_DEG_S = 0.004178;

export function rateDegS(multiple: number | null, max: number): number {
  return multiple === null ? max : Math.min(multiple * SIDEREAL_DEG_S, max);
}

export function rateAvailable(multiple: number | null, max: number): boolean {
  return multiple === null || multiple * SIDEREAL_DEG_S <= max + 1e-9;
}

/** Until a search has found the device, name its driver instead of the technical id. */
export function driverName(id: string): string {
  const [driver = "", ...rest] = id.split(":");
  if (driver === "sim") return t("equipment.driver.sim");
  const readable = rest.join(":");
  // The address of the server says more than the number of the device on it.
  if (driver === "alpaca") return ["Alpaca", /:\/\/([^/]+)/.exec(readable)?.[1]].filter(Boolean).join(", ");
  return readable ? `${readable} (${driver.toUpperCase()})` : id;
}
