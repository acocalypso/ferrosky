// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// Conversions of the system screen.

import type { ApiProblem, Schemas } from "$core/api";

export type Disk = Schemas["DiskMetricsDto"];
export type EventFrame = Schemas["EventFrame"];

const GIB = 1024 ** 3;

/** Free space that no longer lasts a night (`danger`) or two (`warning`). */
export function diskLevel(disk: Disk): "ok" | "warning" | "danger" {
  if (disk.availableBytes < 5 * GIB) return "danger";
  return disk.availableBytes < 20 * GIB ? "warning" : "ok";
}

/** The mounted volume that holds `path`: the longest mount point in front of it. */
export function diskFor(path: string | null | undefined, disks: readonly Disk[]): Disk | undefined {
  if (!path) return undefined;
  const windows = /^[a-z]:/i.test(path);
  const plain = (p: string) => {
    const text = `${p.replaceAll("\\", "/").replace(/\/+$/, "")}/`;
    return windows ? text.toLowerCase() : text;
  };
  const target = plain(path);
  return disks
    .filter((d) => target.startsWith(plain(d.mountPoint)))
    .sort((a, b) => plain(b.mountPoint).length - plain(a.mountPoint).length)[0];
}

export const missingRoute = (error: ApiProblem | null | undefined): boolean =>
  error?.status === 404 && error.reason === "route-not-found";

export const EVENT_TOPICS = [
  "job.finished",
  "device.faulted",
  "device.disconnected",
  "guider.alert",
  "guider.starLost",
  "image.saveFailed",
  "notification.failed",
  "safety.changed",
  "sequence.state",
] as const;

export interface Entry {
  seq: number;
  at: string;
  kind: "jobFailed" | "fault" | "lost" | "guider" | "starLost" | "saveFailed" | "notify" | "unsafe" | "sequence";
  tone: "danger" | "warning";
  /** Job kind, device kind or channel name. */
  subject: string;
  /** A problem object of the daemon, for `ApiProblem.from`. */
  problem?: unknown;
  text?: string;
}

const record = (v: unknown) => (typeof v === "object" && v !== null ? (v as Record<string, unknown>) : {});
const string = (v: unknown) => (typeof v === "string" ? v : "");

/** What an event says in the history, or `null` when it does not matter. */
export function entryOf(event: EventFrame): Entry | null {
  const data = record(event.data);
  const make = (kind: Entry["kind"], tone: Entry["tone"], subject = "", rest: Partial<Entry> = {}) => ({
    seq: event.seq,
    at: event.at,
    kind,
    tone,
    subject,
    ...rest,
  });
  switch (event.topic) {
    case "job.finished":
      return data.state === "failed" ? make("jobFailed", "danger", string(data.kind), { problem: data.error }) : null;
    case "device.faulted":
      return make("fault", "danger", string(data.kind), { problem: data.problem });
    case "device.disconnected":
      return data.reason === "lost" ? make("lost", "danger", string(data.kind)) : null;
    case "guider.alert":
      return data.severity === "info"
        ? null
        : make("guider", data.severity === "warning" ? "warning" : "danger", "", {
            text: [string(data.title), string(data.detail)].filter(Boolean).join(": "),
          });
    case "guider.starLost":
      return make("starLost", "warning");
    case "image.saveFailed":
      return make("saveFailed", "danger", "", { problem: data.problem });
    case "notification.failed":
      return make("notify", "warning", string(data.channelName), { text: string(data.error) });
    case "safety.changed":
      return record(data.status).safe === false ? make("unsafe", "danger") : null;
    case "sequence.state":
      return data.status === "failed" ? make("sequence", "danger", "", { text: string(data.error) }) : null;
    default:
      return null;
  }
}

/** Safety readings repeat; only the change to unsafe is kept. Newest first. */
export function history(events: readonly EventFrame[]): Entry[] {
  const entries: Entry[] = [];
  let unsafe = false;
  for (const event of [...events].sort((a, b) => a.seq - b.seq)) {
    const entry = entryOf(event);
    if (event.topic === "safety.changed") {
      const before = unsafe;
      unsafe = entry !== null;
      if (before) continue;
    }
    if (entry) entries.push(entry);
  }
  return entries.reverse();
}

/** The value at a JSON pointer. */
export function at(value: unknown, pointer: string): unknown {
  return pointer
    .slice(1)
    .split("/")
    .reduce<unknown>((v, key) => record(v)[key], value);
}

/** A merge patch that sets each pointer to its value. */
export function mergePatch(values: Record<string, unknown>): Record<string, unknown> {
  const patch: Record<string, unknown> = {};
  for (const [pointer, value] of Object.entries(values)) {
    const keys = pointer.slice(1).split("/");
    const last = keys.pop() as string;
    let node = patch;
    for (const key of keys) node = (node[key] ??= {}) as Record<string, unknown>;
    node[last] = value;
  }
  return patch;
}

export interface Field {
  pointer: string;
  type: "text" | "optionalText" | "number" | "integer" | "optionalNumber" | "bool" | "format" | "choice";
  /** Text key below `system.field.`. */
  key: string;
  min?: number;
  max?: number;
  /** Stored values of a `choice`; their text keys are the field's key plus the value. */
  choices?: readonly string[];
  advanced?: boolean;
  /** Has an explanation below `system.field.<key>.help`. Only for a `choice`. */
  help?: boolean;
}

export const GROUPS: { id: string; fields: Field[] }[] = [
  {
    id: "site",
    fields: [
      { pointer: "/site/name", type: "text", key: "siteName" },
      { pointer: "/site/latitudeDeg", type: "number", key: "latitude", min: -90, max: 90 },
      { pointer: "/site/longitudeDeg", type: "number", key: "longitude", min: -180, max: 180 },
      { pointer: "/site/elevationM", type: "number", key: "elevation" },
    ],
  },
  {
    id: "camera",
    fields: [
      { pointer: "/camera/gain", type: "optionalNumber", key: "gain" },
      { pointer: "/camera/offset", type: "optionalNumber", key: "offset" },
      { pointer: "/camera/binning", type: "integer", key: "binning", min: 1 },
      { pointer: "/camera/coolingTargetC", type: "number", key: "coolingTarget" },
      { pointer: "/camera/coolingDurationS", type: "number", key: "coolingDuration", min: 0, advanced: true },
      { pointer: "/camera/warmingDurationS", type: "number", key: "warmingDuration", min: 0, advanced: true },
    ],
  },
  {
    id: "flip",
    fields: [
      { pointer: "/telescope/flipEarliestMinutes", type: "optionalNumber", key: "flipEarliest" },
      { pointer: "/telescope/flipLatestMinutes", type: "optionalNumber", key: "flipLatest" },
      { pointer: "/telescope/flipPauseMinutes", type: "number", key: "flipPause", min: 0, max: 60 },
      { pointer: "/telescope/flipAutofocus", type: "bool", key: "flipAutofocus" },
      { pointer: "/telescope/flipRotateImage", type: "bool", key: "flipRotateImage" },
      { pointer: "/telescope/pierSideReversed", type: "bool", key: "pierSide", advanced: true },
      { pointer: "/telescope/mountSiteSync", type: "choice", key: "mountSiteSync", choices: ["ask", "toMount", "fromMount", "never"] },
      { pointer: "/telescope/mountTimeSync", type: "choice", key: "mountTimeSync", choices: ["whenMissing", "always", "never"] },
      { pointer: "/telescope/azimuthKnobArcminPerTurn", type: "optionalNumber", key: "azimuthKnob", min: 0.1, max: 6000, advanced: true },
      { pointer: "/telescope/azimuthKnobClockwise", type: "choice", key: "azimuthKnobClockwise", choices: ["left", "right"], advanced: true },
      { pointer: "/telescope/altitudeKnobArcminPerTurn", type: "optionalNumber", key: "altitudeKnob", min: 0.1, max: 6000, advanced: true },
      { pointer: "/telescope/altitudeKnobClockwise", type: "choice", key: "altitudeKnobClockwise", choices: ["up", "down"], advanced: true },
    ],
  },
  {
    id: "autofocus",
    fields: [
      { pointer: "/autofocus/starDetection", type: "choice", key: "starDetection", choices: ["hocusFocus", "ferrosky"], help: true },
    ],
  },
  {
    id: "rotator",
    fields: [
      { pointer: "/rotator/range", type: "choice", key: "rotatorRange", choices: ["full", "half", "quarter"] },
      { pointer: "/rotator/rangeStartDeg", type: "number", key: "rotatorRangeStart", min: 0, max: 359.9 },
    ],
  },
  {
    id: "domeSafety",
    fields: [
      { pointer: "/domeSafety/closeOnUnsafe", type: "bool", key: "closeOnUnsafe" },
      { pointer: "/domeSafety/requireSafetyMonitor", type: "bool", key: "requireSafetyMonitor" },
      { pointer: "/domeSafety/parkMountBeforeClosing", type: "bool", key: "parkMountBeforeClosing" },
      { pointer: "/domeSafety/requireParkedMount", type: "bool", key: "requireParkedMount" },
      { pointer: "/domeSafety/requireOpenToUnpark", type: "bool", key: "requireOpenToUnpark" },
      { pointer: "/domeSafety/parkDomeBeforeShutter", type: "bool", key: "parkDomeBeforeShutter", advanced: true },
      { pointer: "/domeSafety/homeBeforeParking", type: "bool", key: "homeBeforeParking", advanced: true },
    ],
  },
  {
    id: "dither",
    fields: [
      { pointer: "/guiding/dither/pixels", type: "number", key: "ditherPixels", min: 0 },
      { pointer: "/guiding/dither/everyNExposures", type: "integer", key: "ditherEvery", min: 0 },
      { pointer: "/guiding/dither/raOnly", type: "bool", key: "ditherRaOnly" },
      { pointer: "/guiding/dither/settle/pixels", type: "number", key: "settlePixels", min: 0, advanced: true },
      { pointer: "/guiding/dither/settle/timeS", type: "number", key: "settleTime", min: 0, advanced: true },
      { pointer: "/guiding/dither/settle/timeoutS", type: "number", key: "settleTimeout", min: 0, advanced: true },
    ],
  },
  {
    id: "files",
    fields: [
      { pointer: "/imaging/directory", type: "optionalText", key: "directory" },
      { pointer: "/imaging/fileFormat", type: "format", key: "fileFormat" },
      { pointer: "/imaging/nameTemplates/light", type: "text", key: "templateLight" },
      { pointer: "/imaging/nameTemplates/dark", type: "text", key: "templateDark", advanced: true },
      { pointer: "/imaging/nameTemplates/flat", type: "text", key: "templateFlat", advanced: true },
      { pointer: "/imaging/nameTemplates/bias", type: "text", key: "templateBias", advanced: true },
      { pointer: "/imaging/nameTemplates/snapshot", type: "text", key: "templateSnapshot", advanced: true },
    ],
  },
];

/** `a/b` plus `c`; the root is `""`. */
export const joinPath = (path: string, name: string) => (path ? `${path}/${name}` : name);

/** Route of a folder below a file root, with an optional selected file. */
export function filesRoute(root: string, path: string, file?: string): string {
  const parts = ["system", "files", root, ...path.split("/").filter(Boolean)];
  const route = `/${parts.map(encodeURIComponent).join("/")}`;
  return file === undefined ? route : `${route}?file=${encodeURIComponent(file)}`;
}

export const isImage = (name: string) =>
  /\.(fits?|fts|xisf|tiff?|cr2|cr3|nef|arw|dng|raf|orf|rw2|pef)$/i.test(name);

/** Whole seconds until `expiresAt` on the daemon's clock (`skewMs` = daemon minus device). */
export function secondsLeft(expiresAt: string, now: number, skewMs: number): number {
  const left = (Date.parse(expiresAt) - (now + skewMs)) / 1000;
  return Number.isFinite(left) ? Math.max(0, Math.ceil(left)) : 0;
}

export const countdown = (seconds: number) =>
  `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
