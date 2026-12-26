// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// What the user set in the atlas, remembered on this device.

import type { Schemas } from "$core/api";
import { loadSetting, storeSetting } from "$core/daemon";

const KEY = "ferrosky.atlas";
/** Shared with the framing preview of the targets screen. */
const SURVEY = "ferrosky.survey";

const DEFAULTS = {
  horizontal: true,
  azimuthalGrid: false,
  grid: false,
  meridian: false,
  ecliptic: false,
  cardinals: true,
  atmosphere: false,
  milkyWay: true,
  constellations: true,
  labels: true,
  deepSkyObjects: true,
  solarSystem: true,
  comets: false,
  skySurvey: true,
  hideBelowHorizon: true,
  /** `site` is the horizon of the site without a picture, `plain` a flat one. */
  landscape: "touchnstars" as "touchnstars" | "custom" | "site" | "plain",
  /** `null` shows all. */
  types: null as string[] | null,
  sources: null as string[] | null,
  starGroups: null as string[] | null,
  /** `null` leaves it to the zoom. */
  starLimit: null as number | null,
  galaxyLimit: null as number | null,
  deepSkyLimit: null as number | null,
  showField: true,
  showSecond: false,
  second: { widthPx: 1920, heightPx: 1080, pixelUm: 2.9, focalMm: 200 } as Schemas["Train"],
  coarse: true,
  rotation: 0,
  columns: 1,
  rows: 1,
  overlapPercent: 20,
};
export type AtlasSettings = typeof DEFAULTS;

/** Takes over known values of the right kind only: an older version may have written others. */
export function merged(stored: string | null): AtlasSettings {
  const out: Record<string, unknown> = structuredClone(DEFAULTS);
  let saved: unknown;
  try {
    saved = JSON.parse(stored ?? "{}");
  } catch {
    return out as AtlasSettings;
  }
  if (typeof saved !== "object" || saved === null) return out as AtlasSettings;
  const list = (value: unknown) => Array.isArray(value) && value.every((v) => typeof v === "string");
  const finite = (value: unknown) => typeof value === "number" && Number.isFinite(value);
  for (const [key, value] of Object.entries(saved)) {
    if (!Object.hasOwn(DEFAULTS, key)) continue;
    const standard = DEFAULTS[key as keyof AtlasSettings];
    const fits =
      key === "landscape"
        ? ["touchnstars", "custom", "site", "plain"].includes(value as string)
        : key === "second"
          ? typeof value === "object" && value !== null && Object.keys(DEFAULTS.second).every((k) => finite((value as Record<string, unknown>)[k]))
          : standard === null
            ? value === null || (key.endsWith("Limit") ? finite(value) : list(value))
            : typeof standard === "number"
              ? finite(value)
              : typeof value === typeof standard;
    if (fits) out[key] = value;
  }
  return out as AtlasSettings;
}

/** Live settings; every change is stored. Call it while a component starts. */
export function atlasSettings(): AtlasSettings {
  const settings = $state(merged(loadSetting(KEY)));
  $effect(() => {
    storeSetting(KEY, JSON.stringify(settings));
  });
  return settings;
}

export const surveyChoice = {
  read: (): string => loadSetting(SURVEY) ?? "",
  write: (id: string): void => storeSetting(SURVEY, id),
};
