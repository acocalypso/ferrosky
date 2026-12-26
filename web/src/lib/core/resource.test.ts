// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ApiProblem } from "./api";
import { connect, disconnect } from "./events";
import { resource } from "./resource.svelte";
import { FakeSocket, fakeFetch, fakeSocket, flush, json } from "./testing";

/** A loader whose answers the test releases one by one. */
function deferred() {
  const calls: { resolve: (v: number) => void; reject: (e: unknown) => void; signal: AbortSignal }[] = [];
  const load = (signal: AbortSignal) =>
    new Promise<number>((resolve, reject) => calls.push({ resolve, reject, signal }));
  return { calls, load };
}

let seq = 10;
const emit = (n = 0) => FakeSocket.last.event(++seq, "job.created", { n });

beforeEach(() => {
  vi.useFakeTimers();
  fakeSocket();
  // The session checks the daemon on every hello.
  fakeFetch(({ path }) => json(path === "/system/principal" ? { scope: "read" } : {}));
  connect();
  FakeSocket.last.hello();
});
afterEach(() => {
  disconnect();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe("resource", () => {
  it("never lets a stale answer win", async () => {
    const { calls, load } = deferred();
    const r = resource(load);
    void r.reload();
    expect(calls[0]?.signal.aborted).toBe(true);
    calls[1]?.resolve(2);
    calls[0]?.resolve(1);
    await flush();
    expect(r.data).toBe(2);
    expect(r.loading).toBe(false);
    r.destroy();
  });

  it("keeps old data while reloading and marks a failure stale", async () => {
    const { calls, load } = deferred();
    const r = resource(load);
    calls[0]?.resolve(1);
    await flush();
    void r.reload();
    expect(r.data).toBe(1);
    expect(r.loading).toBe(true);
    expect(r.stale).toBe(false);
    calls[1]?.reject(new ApiProblem(500));
    await flush();
    expect(r.data).toBe(1);
    expect(r.error?.status).toBe(500);
    expect(r.stale).toBe(true);
    r.destroy();
  });

  it("reloads once after events that arrive during a load", async () => {
    const { calls, load } = deferred();
    const r = resource(load, { topics: ["job.*"] });
    emit();
    emit();
    expect(calls).toHaveLength(1);
    calls[0]?.resolve(1);
    await flush();
    expect(calls).toHaveLength(2);
    calls[1]?.resolve(2);
    await flush();
    expect(r.data).toBe(2);
    r.destroy();
  });

  it("applies the reducer, also to events during a load", async () => {
    const { calls, load } = deferred();
    const r = resource(load, {
      topics: ["job.*"],
      reduce: (data, event) => (event.data.n === -1 ? undefined : data + (event.data.n as number)),
    });
    emit(5);
    calls[0]?.resolve(1);
    await flush();
    expect(r.data).toBe(6);
    emit(1);
    expect(r.data).toBe(7);
    expect(calls).toHaveLength(1);
    emit(-1);
    expect(calls).toHaveLength(2);
    r.destroy();
  });

  it("reloads on resync and cleans up on destroy", async () => {
    const { calls, load } = deferred();
    const r = resource(load, { topics: ["job.*"] });
    calls[0]?.resolve(1);
    await flush();
    FakeSocket.last.receive({ op: "gap", from: 1, to: 2 });
    expect(calls).toHaveLength(2);
    r.destroy();
    expect(calls[1]?.signal.aborted).toBe(true);
    expect(FakeSocket.last.sent.at(-1)).toMatchObject({ op: "unsubscribe" });
    FakeSocket.last.receive({ op: "gap", from: 3, to: 4 });
    emit();
    expect(calls).toHaveLength(2);
  });
});
