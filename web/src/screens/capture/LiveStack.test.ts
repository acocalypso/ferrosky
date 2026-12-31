// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
import { cleanup, render, screen } from "@testing-library/svelte";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { fakeFetch, json, problem } from "$core/testing";
import LiveStack from "./LiveStack.svelte";

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

beforeEach(() => {
  vi.stubGlobal(
    "ResizeObserver",
    class {
      observe() {}
      unobserve() {}
      disconnect() {}
    },
  );
});

const session = {
  id: "s1",
  state: "stopped",
  target: "M 42",
  filter: null,
  frames: 12,
  rejectedFrames: 3,
  rejectedSamples: 0,
  memoryBytes: 2048,
  binning: 1,
  combine: "mean",
  kappa: 3,
  masters: {},
  startedAt: "2026-12-22T00:00:00Z",
};

describe("LiveStack", () => {
  it("says so when the daemon has no live stacking", async () => {
    fakeFetch(() => problem(404));
    render(LiveStack);
    expect(await screen.findByText("This Ferrosky has no live stacking")).toBeTruthy();
  });

  it("shows counts and offers to start a stopped session again", async () => {
    fakeFetch(() => json({ items: [session], droppedFrames: 0 }));
    render(LiveStack);
    expect(await screen.findByText("M 42, All filters: stopped")).toBeTruthy();
    expect(screen.getByText("12")).toBeTruthy();
    expect(screen.getByRole("button", { name: "Start again" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Stop stacking" })).toBeNull();
  });

  it("opens the session that is stacking, not a stopped one", async () => {
    const running = { ...session, id: "s2", state: "running", filter: "Duo-Band" };
    const other = { ...session, id: "s3", filter: "Astro" };
    fakeFetch(() => json({ items: [other, running, session], droppedFrames: 0 }));
    render(LiveStack);
    expect(await screen.findByText("M 42, Duo-Band: running")).toBeTruthy();
  });
});
