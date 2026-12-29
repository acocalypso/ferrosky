// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// The mount motion started here (or found running), kept while the user looks elsewhere.

import { api, unwrap } from "$core/api";
import { t } from "$core/i18n.svelte";
import { runJob, type Job, type JobRun } from "$core/jobs.svelte";

export type MotionKind = "slew" | "center";

export interface Motion {
  run: JobRun;
  kind: MotionKind;
  /** Empty for a motion started elsewhere. */
  name: string;
}

const KINDS: Record<string, MotionKind> = {
  "mount.slew": "slew",
  "observatory.center": "center",
  "observatory.center-and-rotate": "center",
};

let current = $state.raw<Motion | null>(null);

export const motion = {
  get current(): Motion | null {
    return current;
  },
  start(kind: MotionKind, name: string, request: () => Promise<Job>): void {
    if (current?.run.running) return;
    current = { run: runJob(request), kind, name };
  },
  dismiss(): void {
    if (!current?.run.running) current = null;
  },
  /** Follow a slew or centring that already runs, e.g. after a reload. */
  async adopt(): Promise<void> {
    if (current?.run.running) return;
    const page = await unwrap(api.GET("/jobs", { params: { query: { state: "running" } } }));
    const job = page.items.find((j) => j.kind in KINDS);
    if (job && !current?.run.running) {
      current = { run: runJob(() => Promise.resolve(job)), kind: KINDS[job.kind] as MotionKind, name: "" };
    }
  },
};

/** The daemon's progress message in the user's language; unknown ones as they are. */
export function phase(message: string | null | undefined): string {
  if (!message) return t("targets.phase.starting");
  const exposure = /^Centering exposure (\d+) of (\d+)$/.exec(message);
  if (exposure) return t("targets.phase.exposure", { n: exposure[1] ?? "", max: exposure[2] ?? "" });
  const known: Record<string, string> = {
    slewing: "slewing",
    "Slewing to the target": "slewing",
    "Slewing to the corrected position": "correcting",
    "Rotating to the requested position angle": "rotating",
  };
  const key = known[message];
  return key ? t(`targets.phase.${key}`) : message;
}
