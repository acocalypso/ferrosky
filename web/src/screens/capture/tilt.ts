// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// Tilt inspector: places in the picture, and which corners the verdict calls worse.

import type { Schemas } from "$core/api";

export type Tilt = Schemas["ImageTiltDto"];
export type Zone = Schemas["FieldZoneDto"];
export type Place = Schemas["FieldPlaceDto"];

/** From here on the corners together are worth a sentence. */
export const CORNERS_PERCENT = 10;

const PLACES = [
  ["topLeft", "top", "topRight"],
  ["left", "centre", "right"],
  ["bottomLeft", "bottom", "bottomRight"],
] as const;

export const zonePlace = (zone: Zone): Place | "centre" => PLACES[zone.row]?.[zone.column] ?? "centre";

/** Whether the verdict calls this corner worse, alone or as a part of a side. */
export function isWorse(zone: Zone, tilt: Tilt["tilt"]): boolean {
  if (!tilt || tilt.level === "none" || zone.row === 1 || zone.column === 1) return false;
  const corner = zonePlace(zone).toLowerCase();
  const worse = tilt.worse.toLowerCase();
  return corner.startsWith(worse) || corner.endsWith(worse);
}
