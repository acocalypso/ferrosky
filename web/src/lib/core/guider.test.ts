// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { connect, disconnect } from "./events";
import { RMS_EVERY_MS, guiderState } from "./guider.svelte";
import { FakeSocket, fakeFetch, fakeSocket, flush, json } from "./testing";

let reads = 0;
beforeEach(() => {
  vi.useFakeTimers();
  reads = 0;
  fakeSocket();
  fakeFetch((call) => {
    if (call.path !== "/guider/state") return json({});
    reads += 1;
    return json({ state: "guiding", rms: { totalArcsec: reads } });
  });
  connect();
  FakeSocket.last.hello();
});
afterEach(() => {
  disconnect();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

it("reads the RMS again while guide steps arrive, but not on each of them", async () => {
  const guider = guiderState();
  await flush();
  const before = reads;
  FakeSocket.last.event(11, "guider.step", {});
  await flush();
  expect(reads).toBe(before);
  vi.setSystemTime(Date.now() + RMS_EVERY_MS);
  FakeSocket.last.event(12, "guider.step", {});
  await flush();
  expect(reads).toBe(before + 1);
  expect(guider.data?.rms?.totalArcsec).toBe(reads);
  FakeSocket.last.event(13, "guider.state", { state: "stopped" });
  expect(guider.data?.state).toBe("stopped");
  guider.destroy();
});
