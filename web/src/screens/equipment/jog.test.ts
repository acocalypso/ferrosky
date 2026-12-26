// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { connect, disconnect, jog } from "$core/events";
import { fakeSocket, FakeSocket, flush } from "$core/testing";
import { Jogger } from "./jog";

type Answer = { resolve: () => void; reject: (error: unknown) => void };

function setup() {
  const sent: string[] = [];
  const answers: Answer[] = [];
  const refused = vi.fn();
  const stopLost = vi.fn();
  const jogger = new Jogger({
    send: (direction, rate) => {
      sent.push(`${direction} ${rate}`);
      return new Promise<void>((resolve, reject) => answers.push({ resolve, reject }));
    },
    refused,
    stopLost,
  });
  return { jogger, sent, answers, refused, stopLost };
}

beforeEach(() => vi.useFakeTimers());
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe("Jogger", () => {
  it("repeats every 500 ms and sends nothing after the stop", () => {
    const { jogger, sent } = setup();
    jogger.start("north", 0.1);
    vi.advanceTimersByTime(1000);
    jogger.stop();
    jogger.stop();
    vi.advanceTimersByTime(5000);
    expect(sent).toEqual(["north 0.1", "north 0.1", "north 0.1", "north 0"]);
    expect(jogger.held).toBeNull();
  });

  it("stops the old direction before a new one starts", () => {
    const { jogger, sent } = setup();
    jogger.start("north", 1);
    jogger.start("east", 1);
    expect(sent).toEqual(["north 1", "north 0", "east 1"]);
  });

  it("ends the hold and reports a refused start", async () => {
    const { jogger, sent, answers, refused } = setup();
    jogger.start("west", 1);
    answers[0]!.reject(new Error("parked"));
    await flush();
    vi.advanceTimersByTime(5000);
    expect(sent).toEqual(["west 1", "west 0"]);
    expect(refused).toHaveBeenCalledOnce();
    expect(jogger.held).toBeNull();
  });

  it("ends the hold on a refused repeat", async () => {
    const { jogger, sent, answers, refused } = setup();
    jogger.start("west", 1);
    answers[0]!.resolve();
    vi.advanceTimersByTime(500);
    answers[1]!.reject(new Error("busy"));
    await flush();
    vi.advanceTimersByTime(5000);
    expect(sent).toEqual(["west 1", "west 1", "west 0"]);
    expect(refused).toHaveBeenCalledOnce();
  });

  it("ignores a late rejection of an earlier hold", async () => {
    const { jogger, sent, answers, refused } = setup();
    jogger.start("north", 1);
    jogger.stop();
    jogger.start("north", 1);
    answers[0]!.reject(new Error("late"));
    await flush();
    expect(refused).not.toHaveBeenCalled();
    expect(jogger.held).toBe("north");
    expect(sent).toEqual(["north 1", "north 0", "north 1"]);
    jogger.stop();
  });

  it("asks for another way to stop when the stop is not delivered", async () => {
    const { jogger, answers, stopLost } = setup();
    jogger.start("south", 1);
    jogger.stop();
    answers[1]!.reject(new Error("network"));
    await flush();
    expect(stopLost).toHaveBeenCalledOnce();
  });

  it("does not move at a rate of zero", () => {
    const { jogger, sent } = setup();
    jogger.start("south", 0);
    expect(sent).toEqual([]);
  });

  it("ends the hold when the real socket drops", async () => {
    fakeSocket();
    connect();
    FakeSocket.last.hello();
    const refused = vi.fn();
    const stopLost = vi.fn();
    const jogger = new Jogger({ send: jog, refused, stopLost });
    jogger.start("east", 1);
    const socket = FakeSocket.last;
    socket.drop();
    await flush();
    expect(refused).toHaveBeenCalledOnce();
    expect(stopLost).toHaveBeenCalledOnce();
    expect(jogger.held).toBeNull();
    expect(socket.sent.filter((m) => m.op === "mount.jog")).toHaveLength(1);
    disconnect();
  });
});
