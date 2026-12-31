// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// Combined devices: several safety monitors, weather stations or switch boxes as one device.

import type { Schemas } from "$core/api";

export type HubKind = "safetyMonitor" | "weather" | "switch";

export interface Hub {
  id: string;
  name: string;
  kind: HubKind;
  members: string[];
  minSafe?: number;
  sensorSources?: Record<string, string>;
}

/** The kinds that can be combined, with the start of the id of a new one and its text key. */
export const HUB_KINDS: { kind: HubKind; prefix: string; name: string }[] = [
  { kind: "safetyMonitor", prefix: "safety", name: "profile.hub-safety" },
  { kind: "weather", prefix: "weather", name: "profile.hub-weather" },
  { kind: "switch", prefix: "switch", name: "profile.hub-switch" },
];

/** The values of a weather station with their text keys. */
export const SENSORS: [string, string][] = [
  ["cloudCover", "profile.sensor-cloud-cover"],
  ["rainRate", "profile.sensor-rain-rate"],
  ["temperature", "profile.sensor-temperature"],
  ["humidity", "profile.sensor-humidity"],
  ["dewPoint", "profile.sensor-dew-point"],
  ["pressure", "profile.sensor-pressure"],
  ["windSpeed", "profile.sensor-wind-speed"],
  ["windGust", "profile.sensor-wind-gust"],
  ["windDirection", "profile.sensor-wind-direction"],
  ["skyTemperature", "profile.sensor-sky-temperature"],
  ["skyBrightness", "profile.sensor-sky-brightness"],
  ["skyQuality", "profile.sensor-sky-quality"],
  ["starFwhm", "profile.sensor-star-fwhm"],
];

export type Known = Record<HubKind, Schemas["DeviceDescriptorDto"][]>;

/** The devices of a kind that can still become a member. */
export const free = (known: Known | undefined, kind: HubKind, members: string[] = []) =>
  (known?.[kind] ?? []).filter((device) => !device.id.startsWith("hub:") && !members.includes(device.id));

/** A new combined device around its first member, with a free id. */
export function newHub(hubs: Hub[], kind: HubKind, name: string, member: string): Hub {
  const prefix = HUB_KINDS.find((it) => it.kind === kind)?.prefix ?? "hub";
  let number = 1;
  while (hubs.some((hub) => hub.id === `${prefix}-${number}`)) number += 1;
  return { id: `${prefix}-${number}`, name, kind, members: [member] };
}

/** The hub without a member and without the rules made for it. */
export function withoutMember(hub: Hub, member: string): Hub {
  const { minSafe, sensorSources, ...rest } = hub;
  const members = hub.members.filter((id) => id !== member);
  const sources = Object.entries(sensorSources ?? {}).filter(([, id]) => id !== member);
  return {
    ...rest,
    members,
    ...(minSafe !== undefined && minSafe <= members.length ? { minSafe } : {}),
    ...(sources.length > 0 ? { sensorSources: Object.fromEntries(sources) } : {}),
  };
}

/** The hub with a sensor bound to a member, or taken from the first member that has it. */
export function withSource(hub: Hub, sensor: string, member: string): Hub {
  const { sensorSources, ...rest } = hub;
  const sources = { ...sensorSources };
  if (member) sources[sensor] = member;
  else delete sources[sensor];
  return Object.keys(sources).length > 0 ? { ...rest, sensorSources: sources } : rest;
}

/** The hub that is safe with at least `count` safe members, or only with all of them. */
export function withMinSafe(hub: Hub, count: number | null): Hub {
  const { minSafe: _, ...rest } = hub;
  return count === null ? rest : { ...rest, minSafe: count };
}
