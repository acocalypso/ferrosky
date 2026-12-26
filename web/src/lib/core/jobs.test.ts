// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ApiProblem } from "./api";
import { connect, disconnect } from "./events";
import { runJob, type Job } from "./jobs.svelte";
import { FakeSocket, fakeFetch, fakeSocket, flush, json, problem } from "./testing";

const job = (state: Job["state"], extra: Partial<Job> = {}): Job => ({
  id: "j1", kind: "camera.capture", state, progress: {}, resources: [], createdAt: "2026-12-22T00:00:00Z", ...extra,
});

let seq = 10;
const emit = (topic: string, data: object) => FakeSocket.last.event(++seq, topic, data as Record<string, unknown>);

beforeEach(() => {
  vi.useFakeTimers();
  fakeSocket();
  // The session checks the daemon on every hello.
  fakeFetch(() => json({}));
  connect();
  FakeSocket.last.hello();
});
afterEach(() => {
  disconnect();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe("runJob", () => {
  it("follows progress to success and unsubscribes", async () => {
    const run = runJob(async () => job("running"));
    await flush();
    emit("job.progress", { id: "other", progress: { fraction: 0.9 } });
    emit("job.progress", { id: "j1", progress: { fraction: 0.5 } });
    expect(run.progress?.fraction).toBe(0.5);
    emit("job.finished", job("succeeded", { result: { imageId: "i" } }));
    await expect(run.done).resolves.toMatchObject({ result: { imageId: "i" } });
    expect(run.running).toBe(false);
    expect(FakeSocket.last.sent.at(-1)).toMatchObject({ op: "unsubscribe" });
  });

  it("reports failure with the job's problem", async () => {
    const run = runJob(async () => job("running"));
    await flush();
    emit("job.finished", job("failed", { error: { status: 409, reason: "mount-parked" } as never }));
    await expect(run.done).rejects.toMatchObject({ reason: "mount-parked" });
    expect(run.state).toBe("failed");
  });

  it("does not miss a finish that beats the start response", async () => {
    let answer!: (j: Job) => void;
    const run = runJob(() => new Promise<Job>((r) => (answer = r)));
    emit("job.finished", job("succeeded"));
    answer(job("running"));
    await flush();
    expect(run.state).toBe("succeeded");
  });

  it("reports a failed start", async () => {
    const run = runJob(() => Promise.reject(new ApiProblem(409, { reason: "resource-busy" })));
    await expect(run.done).rejects.toMatchObject({ reason: "resource-busy" });
    expect(run.state).toBe("failed");
  });

  it("cancels, also when asked before the job has an id", async () => {
    const calls = fakeFetch(() => json(job("running"), 202));
    const run = runJob(async () => job("running"));
    await run.cancel();
    await flush();
    expect(calls).toMatchObject([{ method: "DELETE", path: "/jobs/j1" }]);
    emit("job.finished", job("cancelled"));
    await expect(run.done).rejects.toMatchObject({ reason: "operation-cancelled" });
    expect(run.state).toBe("cancelled");
  });

  it("reads the job after a reconnect", async () => {
    const calls = fakeFetch(() => json(job("succeeded")));
    const run = runJob(async () => job("running"));
    await flush();
    FakeSocket.last.drop();
    await vi.advanceTimersByTimeAsync(1_000);
    FakeSocket.last.hello();
    await flush();
    expect(calls).toMatchObject([{ method: "GET", path: "/jobs/j1" }]);
    expect(run.state).toBe("succeeded");
  });

  it("fails when the job is gone after a gap", async () => {
    fakeFetch(() => problem(404, { reason: "job-not-found" }));
    const run = runJob(async () => job("running"));
    await flush();
    FakeSocket.last.receive({ op: "gap", from: 1, to: 2 });
    await expect(run.done).rejects.toMatchObject({ status: 404 });
  });
});
