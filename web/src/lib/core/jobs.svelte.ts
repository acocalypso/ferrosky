// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { ApiProblem, api, unwrap, type Schemas } from "./api";
import { onResync, subscribe, type ServerEvent } from "./events";

export type Job = Schemas["Job"];

export interface JobRun {
  readonly job: Job | null;
  /** `starting` until the daemon has accepted the job; `failed` also when starting failed. */
  readonly state: "starting" | Job["state"];
  readonly progress: Schemas["JobProgress"] | null;
  readonly error: ApiProblem | null;
  readonly running: boolean;
  /** The succeeded job; rejects with `ApiProblem` when it failed or was cancelled. */
  readonly done: Promise<Job>;
  /** Ask the daemon to cancel; the state changes when it has. */
  cancel(): Promise<void>;
}

const FINAL = new Set<Job["state"]>(["succeeded", "failed", "cancelled"]);

/** Start a job and follow it to its end through events, with a GET after any reconnect. */
export function runJob(start: () => Promise<Job>): JobRun {
  let job = $state.raw<Job | null>(null);
  let state = $state<JobRun["state"]>("starting");
  let progress = $state.raw<Schemas["JobProgress"] | null>(null);
  let error = $state.raw<ApiProblem | null>(null);
  let cancelRequested = false;
  let early: ServerEvent[] = [];
  let resolve: (job: Job) => void;
  let reject: (problem: ApiProblem) => void;
  const done = new Promise<Job>((yes, no) => {
    resolve = yes;
    reject = no;
  });
  // Callers may only watch the reactive state.
  done.catch(() => {});

  const running = () => state === "starting" || state === "queued" || state === "running";

  function end(problem: ApiProblem | null): void {
    error = problem;
    unsubscribe();
    unresync();
    early = [];
    if (problem) reject(problem);
    else if (job) resolve(job);
  }

  function apply(next: Job): void {
    // A late GET or progress answer must not revive a finished job.
    if (!running()) return;
    job = next;
    state = next.state;
    progress = next.progress;
    if (!FINAL.has(next.state)) return;
    if (next.state === "succeeded") end(null);
    else if (next.state === "cancelled") {
      end(new ApiProblem(0, { reason: "operation-cancelled" }));
    } else end(ApiProblem.from(next.error?.status ?? 500, next.error));
  }

  function fail(problem: unknown): void {
    if (!running()) return;
    state = "failed";
    end(problem instanceof ApiProblem ? problem : new ApiProblem(0, { detail: String(problem) }));
  }

  function receive(event: ServerEvent): void {
    if (!job) {
      // The job can finish before the start request returns. Progress is replaceable.
      if (event.topic === "job.finished") early.push(event);
      return;
    }
    if (!running() || event.data.id !== job.id) return;
    if (event.topic === "job.progress") {
      progress = event.data.progress as Schemas["JobProgress"];
      state = "running";
    } else if (event.topic === "job.finished") apply(event.data as unknown as Job);
  }

  async function read(): Promise<void> {
    if (!job || !running()) return;
    try {
      apply(await unwrap(api.GET("/jobs/{id}", { params: { path: { id: job.id } } })));
    } catch (e) {
      // Gone: the daemon restarted or dropped it. Other errors wait for the next reconnect.
      if (e instanceof ApiProblem && e.status === 404) fail(e);
    }
  }

  async function cancel(): Promise<void> {
    if (!running()) return;
    if (!job) {
      cancelRequested = true;
      return;
    }
    await unwrap(api.DELETE("/jobs/{id}", { params: { path: { id: job.id } } }));
  }

  const unsubscribe = subscribe(["job.progress", "job.finished"], receive);
  const unresync = onResync(() => void read());

  void (async () => {
    try {
      const started = await start();
      const finished = early.find((e) => e.data.id === started.id);
      apply(started);
      if (finished) apply(finished.data as unknown as Job);
      early = [];
      if (cancelRequested) await cancel().catch((e: unknown) => (error = e as ApiProblem));
    } catch (e) {
      fail(e);
    }
  })();

  return {
    get job() {
      return job;
    },
    get state() {
      return state;
    },
    get progress() {
      return progress;
    },
    get error() {
      return error;
    },
    get running() {
      return running();
    },
    done,
    cancel,
  };
}
