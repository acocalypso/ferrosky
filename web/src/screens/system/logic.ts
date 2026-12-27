// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// Conversions of the system screen.

import type { ApiProblem, Schemas } from "$core/api";

export type Disk = Schemas["DiskMetricsDto"];
export type EventFrame = Schemas["EventFrame"];

const GIB = 1024 ** 3;

/** The name a token is shown with: a signed-in device has `pair-<32 hex digits>-<device>`. */
export const shownToken = (name: string): string => /^pair-[0-9a-f]{32}-(.+)$/i.exec(name)?.[1] ?? name;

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
