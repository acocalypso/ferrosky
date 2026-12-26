// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// Connecting devices, one or all. Results stay while the user looks at other screens.

import { api, unwrap } from "$core/api";
import { runJob, type Job, type JobRun } from "$core/jobs.svelte";
import { connectAll, pending, type SlotChoice } from "./connect";
import { guiderSource, pathOf, type Kind } from "./kinds";

interface Batch {
  running: boolean;
  current: Kind | null;
  connected: number;
  total: number;
}

export const rig = $state({
  /** The last failure of each slot. */
  errors: {} as Partial<Record<Kind, unknown>>,
  busy: {} as Partial<Record<Kind, boolean>>,
  batch: null as Batch | null,
});

let run: JobRun | null = null;
let cancelled = false;

async function follow(start: () => Promise<Job>): Promise<void> {
  run = runJob(start);
  await run.done;
}

async function start(kind: Kind, deviceId: string | null | undefined): Promise<void> {
  if (kind === "guider") {
    const source = guiderSource(deviceId);
    await follow(async () => (await unwrap(api.POST("/guider/connection", { body: { source } }))) as Job);
  } else {
    await follow(
      async () =>
        (await unwrap(
          api.PUT("/devices/{kind}/connection", {
            params: { path: { kind: pathOf(kind) } },
            body: deviceId ? { deviceId } : {},
          }),
        )) as Job,
    );
  }
}

async function guarded(kind: Kind, action: () => Promise<unknown>): Promise<void> {
  if (rig.busy[kind]) return;
  rig.busy[kind] = true;
  delete rig.errors[kind];
  try {
    await action();
  } catch (error) {
    rig.errors[kind] = error;
  } finally {
    rig.busy[kind] = false;
  }
}

export const connect = (kind: Kind, deviceId: string | null | undefined) =>
  guarded(kind, () => start(kind, deviceId));

export const disconnect = (kind: Kind) =>
  guarded(kind, () =>
    kind === "guider"
      ? unwrap(api.DELETE("/guider/connection"))
      : unwrap(api.DELETE("/devices/{kind}/connection", { params: { path: { kind: pathOf(kind) } } })),
  );

export async function connectEverything(slots: SlotChoice[]): Promise<void> {
  if (rig.batch?.running) return;
  const todo = pending(slots);
  rig.batch = { running: true, current: null, connected: 0, total: todo.length };
  rig.errors = {};
  cancelled = false;
  try {
    // The daemon's own connect job would start INDI; a failure here shows on the INDI slots.
    if (todo.some((s) => s.deviceId?.startsWith("indi:"))) {
      await unwrap(api.POST("/indi/server/start")).catch(() => {});
    }
    await connectAll(
      slots,
      async (slot) => {
        rig.busy[slot.kind] = true;
        try {
          await start(slot.kind, slot.deviceId);
        } finally {
          rig.busy[slot.kind] = false;
        }
      },
      (result, kind) => {
        if (!rig.batch) return;
        rig.batch.current = kind;
        if (!result) return;
        if (result.error === null) rig.batch.connected += 1;
        else rig.errors[kind] = result.error;
      },
      () => cancelled,
    );
  } finally {
    if (rig.batch) rig.batch = { ...rig.batch, running: false, current: null };
  }
}

/** Stop after the current device and ask the daemon to cancel it. */
export function cancelConnect(): void {
  cancelled = true;
  void run?.cancel().catch(() => {});
}
