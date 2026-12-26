// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setToken } from "./api";
import { setDaemonUrl } from "./daemon";
import { connect, disconnect, jog, onConnection, onResync, subscribe } from "./events";
import { FakeSocket, fakeSocket, flush } from "./testing";

const cleanup: (() => void)[] = [];
const sub = (topics: string[], handler = vi.fn()) => {
  cleanup.push(subscribe(topics, handler));
  return handler;
};
const ops = (socket: FakeSocket) => socket.sent.filter((m) => m.op !== "ping");

beforeEach(() => {
  vi.useFakeTimers();
  vi.spyOn(Math, "random").mockReturnValue(1);
  fakeSocket();
});
afterEach(() => {
  disconnect();
  cleanup.splice(0).forEach((f) => f());
  setToken(null);
  setDaemonUrl(null);
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe("events", () => {
  it("derives the URL from the daemon and adds the token only when set", () => {
    connect();
    expect(FakeSocket.last.url).toBe(`${location.origin.replace("http", "ws")}/api/v1/ws`);
    expect(FakeSocket.last.protocol).toBe("ferrosky.v1");
    disconnect();
    setDaemonUrl("https://scope:7420");
    setToken("a b");
    connect();
    expect(FakeSocket.last.url).toBe("wss://scope:7420/api/v1/ws?access_token=a%20b");
    disconnect();
    setDaemonUrl("http://other:7420");
    connect();
    expect(FakeSocket.last.url).toBe("ws://other:7420/api/v1/ws");
  });

  it("reloads once the first subscription holds, so nothing changes unseen before it", async () => {
    vi.resetModules();
    const fresh = await import("./events");
    const resync = vi.fn();
    const done = [fresh.onResync(resync), fresh.subscribe(["job.*"], () => {})];
    fresh.connect();
    const socket = FakeSocket.last;
    socket.hello();
    expect(resync).not.toHaveBeenCalled();
    const { id } = ops(socket)[0] as { id: string };
    const answer = () => socket.onmessage?.({ data: JSON.stringify({ op: "subscribed", id }) } as MessageEvent);
    answer();
    answer();
    expect(resync).toHaveBeenCalledTimes(1);
    fresh.disconnect();
    done.forEach((f) => f());
  });

  it("reference-counts topics on one socket", () => {
    connect();
    const socket = FakeSocket.last;
    socket.hello();
    const first = subscribe(["job.*"], () => {});
    const second = subscribe(["job.*"], () => {});
    first();
    first();
    expect(ops(socket)).toEqual([{ op: "subscribe", id: expect.any(String), topics: ["job.*"] }]);
    second();
    expect(ops(socket).at(-1)).toMatchObject({ op: "unsubscribe", topics: ["job.*"] });
    expect(FakeSocket.all).toHaveLength(1);
  });

  it("dispatches by pattern, keeps opt-in topics exact and survives a throwing handler", () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    sub(["*"], vi.fn(() => { throw new Error("boom"); }));
    const all = sub(["*"]);
    const jobs = sub(["job.*"]);
    const log = sub(["log"]);
    connect();
    FakeSocket.last.hello();
    FakeSocket.last.event(11, "job.created");
    FakeSocket.last.event(12, "log");
    expect(all).toHaveBeenCalledTimes(1);
    expect(jobs).toHaveBeenCalledTimes(1);
    expect(log).toHaveBeenCalledTimes(1);
  });

  it("reconnects with backoff, resumes after the last event and resyncs", async () => {
    const resync = vi.fn();
    const state = vi.fn();
    cleanup.push(onResync(resync), onConnection(state));
    sub(["job.*"]);
    connect();
    FakeSocket.last.hello("s1", 10);
    resync.mockClear();
    expect(ops(FakeSocket.last)[0]).not.toHaveProperty("resumeAfter");
    FakeSocket.last.event(15, "job.created");
    FakeSocket.last.drop();
    expect(state).toHaveBeenLastCalledWith(false);
    await vi.advanceTimersByTimeAsync(499);
    expect(FakeSocket.all).toHaveLength(1);
    await vi.advanceTimersByTimeAsync(1);
    expect(FakeSocket.all).toHaveLength(2);
    FakeSocket.last.hello("s1", 40);
    expect(ops(FakeSocket.last)[0]).toMatchObject({ resumeAfter: 15, topics: ["job.*"] });
    expect(resync).toHaveBeenCalledTimes(1);
    // A restarted daemon has another sequence.
    FakeSocket.last.drop();
    await vi.advanceTimersByTimeAsync(500);
    FakeSocket.last.hello("s2", 3);
    expect(ops(FakeSocket.last)[0]).not.toHaveProperty("resumeAfter");
    expect(resync).toHaveBeenCalledTimes(2);
  });

  it("caps the backoff at 15 s and retries at once when online", async () => {
    connect();
    for (const delay of [500, 1000, 2000, 4000, 8000, 15_000, 15_000, 15_000]) {
      FakeSocket.last.drop();
      await vi.advanceTimersByTimeAsync(delay);
    }
    expect(FakeSocket.all).toHaveLength(9);
    FakeSocket.last.drop();
    window.dispatchEvent(new Event("online"));
    expect(FakeSocket.all).toHaveLength(10);
    FakeSocket.last.drop();
    document.dispatchEvent(new Event("visibilitychange"));
    expect(FakeSocket.all).toHaveLength(11);
    await vi.advanceTimersByTimeAsync(60);
    expect(FakeSocket.all).toHaveLength(11);
  });

  it("calls resync on a gap", () => {
    const resync = vi.fn();
    cleanup.push(onResync(resync));
    connect();
    FakeSocket.last.hello();
    resync.mockClear();
    FakeSocket.last.receive({ op: "gap", from: 11, to: 90 });
    expect(resync).toHaveBeenCalledOnce();
  });

  it("detects a dead socket with pings", async () => {
    connect();
    const socket = FakeSocket.last;
    socket.hello();
    await vi.advanceTimersByTimeAsync(5_000);
    expect(socket.sent.at(-1)).toMatchObject({ op: "ping" });
    socket.receive({ op: "pong" });
    await vi.advanceTimersByTimeAsync(9_000);
    expect(socket.closed).toBe(false);
    await vi.advanceTimersByTimeAsync(2_000);
    expect(socket.closed).toBe(true);
    await vi.advanceTimersByTimeAsync(500);
    expect(FakeSocket.all).toHaveLength(2);
    // No hello either: give up after 10 s.
    await vi.advanceTimersByTimeAsync(10_000);
    expect(FakeSocket.all[1]?.closed).toBe(true);
  });

  it("stays closed after disconnect", async () => {
    connect();
    FakeSocket.last.drop();
    disconnect();
    await vi.advanceTimersByTimeAsync(60_000);
    expect(FakeSocket.all).toHaveLength(1);
  });

  it("settles jog commands", async () => {
    await expect(jog("east", 1)).rejects.toMatchObject({ reason: "network" });
    connect();
    const socket = FakeSocket.last;
    socket.hello();
    const ok = jog("east", 1);
    socket.receive({ op: "result", id: socket.sent.at(-1)?.id });
    await ok;
    const refused = jog("east", 1).catch((e: unknown) => e);
    socket.receive({ op: "error", id: socket.sent.at(-1)?.id, problem: { status: 409, reason: "mount-parked" } });
    expect(await refused).toMatchObject({ status: 409, reason: "mount-parked" });
    const lost = jog("east", 1).catch((e: unknown) => e);
    socket.drop();
    await flush();
    expect(await lost).toMatchObject({ reason: "network" });
  });
});
