// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// The stop of everything (`POST /observatory/stop`, API.md "Stop and secure").

import { api, ApiProblem, unwrap, type Schemas } from "$core/api";

export interface Step {
  step: string;
  status: "done" | "skipped" | "failed";
  message: string;
}
export type StopPhase = "idle" | "pending" | "done" | "failed";

/** The daemon holds the answer this long; after that the job is asked for again. */
const WAIT = "wait=20";
const ROUNDS = 6;

let phase = $state<StopPhase>("idle");
let steps = $state.raw<Step[]>([]);
let error = $state.raw<ApiProblem | null>(null);
// Ignore accidental double taps, then allow an explicit retry even if the
// first transport has not returned. Never resend a hardware command on a timer.
const RETRY_MS = 3000;
let retryReady = $state(false);
let active: AbortController | null = null;
let generation = 0;

const unfinished = (job: Schemas["Job"]) => job.state === "queued" || job.state === "running";

/** The steps of a finished stop job: its result, or the extra member of its problem. */
function stepsOf(job: Schemas["Job"]): Step[] {
  const source = (job.result ?? job.error) as { steps?: unknown } | null | undefined;
  return Array.isArray(source?.steps) ? (source.steps as Step[]) : [];
}

async function run(): Promise<void> {
  if (phase === "pending" && !retryReady) return;
  const mine = ++generation;
  active?.abort();
  active = new AbortController();
  const { signal } = active;
  retryReady = false;
  const timer = setTimeout(() => {
    if (mine === generation) retryReady = true;
  }, RETRY_MS);
  phase = "pending";
  steps = [];
  error = null;
  try {
    let job = await unwrap(api.POST("/observatory/stop", { signal, params: { header: { Prefer: WAIT } } }));
    for (let i = 0; i < ROUNDS && unfinished(job); i++) {
      if (mine !== generation) return;
      job = await unwrap(
        api.GET("/jobs/{id}", { signal, params: { path: { id: job.id }, header: { Prefer: WAIT } } }),
      );
    }
    if (mine !== generation) return;
    steps = stepsOf(job);
    if (job.state === "succeeded") phase = "done";
    else {
      error = unfinished(job)
        ? new ApiProblem(0, { reason: "request-timeout" })
        : ApiProblem.from(job.error?.status ?? 500, job.error);
      phase = "failed";
    }
  } catch (e) {
    if (mine !== generation) return;
    error = e instanceof ApiProblem ? e : new ApiProblem(0, { reason: "network" });
    phase = "failed";
  } finally {
    clearTimeout(timer);
    if (mine === generation) {
      active = null;
      retryReady = false;
    }
  }
}

export const stop = {
  get retryReady(): boolean {
    return retryReady;
  },
  get phase(): StopPhase {
    return phase;
  },
  get steps(): Step[] {
    return steps;
  },
  get error(): ApiProblem | null {
    return error;
  },
  run,
  dismiss(): void {
    generation += 1;
    active?.abort();
    active = null;
    retryReady = false;
    phase = "idle";
  },
};
