// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/svelte";
import { afterEach, describe, expect, it, vi } from "vitest";
import { navigate } from "$core/router.svelte";
import { session } from "$core/session.svelte";
import { fakeFetch, fakeSocket, FakeSocket, json } from "$core/testing";
import { timeTicks } from "../capture/night";
import { allNights, band, eventDetail, eventKey, fileName, lanes, neighbour, nightSpan, suspicion, toSummary, type Details, type Frame, type Report } from "./reports";
import Reports from "./Reports.svelte";

const at = (time: string) => `2026-12-30T${time}:00Z`;
const quality = {};

const details = {
  profile: "Garten",
  utcOffsetMin: 60,
  devices: [{ kind: "camera", name: "Kamera" }],
  time: [
    { kind: "exposure", seconds: 5400, count: 9 },
    { kind: "waiting", seconds: 1799.5, count: 0 },
    { kind: "flip", seconds: 0.5, count: 1 },
  ],
  yieldShare: 0.75,
  spans: [
    { kind: "exposure", target: 0, from: at("20:00"), to: at("21:00") },
    { kind: "waiting", from: at("21:00"), to: at("21:30") },
    { kind: "exposure", target: 1, from: at("21:30"), to: at("22:00") },
  ],
  frames: [
    { at: at("20:00"), target: 0, filter: "L", exposureS: 600, hfrPx: 2, stars: 100, blurred: false, fewStars: false },
    { at: at("20:30"), target: 0, filter: "L", exposureS: 600, hfrPx: 4, stars: 20, blurred: true, fewStars: true },
  ],
  autofocus: [],
  quality,
  targets: [],
} as unknown as Details;

const report = {
  id: "new",
  openedAt: at("20:00"),
  closedAt: at("22:00"),
  closeReason: "dawn",
  sequenceRuns: 1,
  totals: { images: 2, lights: 2, exposureS: 5400, medianHfrPx: 3, frameTypes: {} },
  targets: [
    { name: "M 31", frames: 6, exposureS: 3600, filters: [{ filter: "L", frames: 6, exposureS: 3600 }] },
    { name: null, frames: 3, exposureS: 1800, filters: [{ filter: null, frames: 3, exposureS: 1800 }] },
  ],
  guiding: { steps: 0, unit: "arcsec", starLost: 0 },
  autofocus: { runs: 0, failed: 0 },
  flips: { started: 0, finished: 0, failed: 0 },
  safety: {},
  timeline: [],
  details,
} as unknown as Report;

describe("course of the night", () => {
  it("has a row per target and use, without what took no time", () => {
    const rows = lanes(report, details);
    expect(rows.map(({ target, use, count }) => [target, use, count])).toEqual([
      [0, "exposure", 6],
      [1, "exposure", 3],
      [null, "waiting", 0],
    ]);
    expect(rows[0]!.share).toBeCloseTo(50);
    expect(rows[2]!.pieces).toEqual([{ start: Date.parse(at("21:00")), end: Date.parse(at("21:30")) }]);
  });

  it("draws the pieces inside the night, the shortest one pixel wide", () => {
    const range = nightSpan(details)!;
    expect(range).toEqual({ start: Date.parse(at("20:00")), end: Date.parse(at("22:00")) });
    const short = { start: range.end - 1000, end: range.end };
    expect(band([{ start: range.start, end: Date.parse(at("21:00")) }, short], range, 200, 10)).toBe(
      "M0 0h100v10H0zM200 0h1v10H200z",
    );
    expect(nightSpan({ ...details, spans: [] })).toBeNull();
  });
});

describe("names and numbers of a report", () => {
  it("compares filters without their spelling", () => {
    expect(allNights({ ha: 60, "": 5 }, "Ha")).toBe(60);
    expect(allNights({ ha: 60, "": 5 }, null)).toBe(5);
    expect(allNights({ ha: 60 }, "L")).toBeNull();
  });

  it("says why a frame needs a look", () => {
    const frame = (blurred: boolean, fewStars: boolean) => suspicion({ blurred, fewStars } as Frame);
    expect([frame(true, true), frame(true, false), frame(false, true), frame(false, false)]).toEqual(["both", "blurred", "fewStars", null]);
  });

  it("names an event once, with its cause", () => {
    const named = (kind: string, text: string) => [eventKey({ kind, text }), eventDetail({ kind, text })];
    expect(named("deviceLost", "camera zwo:1 lost")).toEqual(["event.device", "camera zwo:1"]);
    expect(named("jobFailed", "Job x failed: y")).toEqual(["event.error", "Job x failed: y"]);
    expect(named("autofocus", "Autofocus failed: no minimum")).toEqual(["event.autofocus", "no minimum"]);
    expect(named("flip", "Meridian flip finished")).toEqual(["event.flip", ""]);
    expect(named("flip", "Meridian flip failed: no solution")).toEqual(["event.flipFailed", "no solution"]);
    expect(named("interrupted", "Ferrosky stopped and was started again")).toEqual(["event.interrupted", ""]);
  });

  it("names the page by the time at the telescope", () => {
    expect(fileName("2026-12-30T23:04:00Z", "Europe/Berlin")).toBe("night-2026-12-31-0004.html");
    expect(fileName("2026-12-30T23:04:00Z", "Nowhere/Land")).toMatch(/^night-2026-12-3\d-\d{4}\.html$/);
    const [first] = timeTicks(Date.parse(at("20:10")), Date.parse(at("23:00")), 3, "Asia/Kolkata");
    expect(new Date(first!).toISOString()).toBe("2026-12-30T20:30:00.000Z");
  });

  it("turns a frame into a picture of the charts", () => {
    expect(toSummary(details.frames[1]!, 1, report)).toMatchObject({ id: "1", targetName: "M 31", hfrPx: 4, starCount: 20, stats: null });
  });

  it("goes to the next older night after a deletion", () => {
    const list = [{ id: "c" }, { id: "b" }, { id: "a" }];
    expect(neighbour(list, "c")?.id).toBe("b");
    expect(neighbour(list, "a")?.id).toBe("b");
    expect(neighbour([{ id: "a" }], "a")).toBeUndefined();
  });
});

describe("the view", () => {
  const summary = (id: string, opened: string) => ({
    id, openedAt: opened, closedAt: at("22:00"), closeReason: "dawn", images: 2, exposureS: 5400, targets: ["M 31"],
  });

  async function setup({ scope = "control", enabled = true, nights = [summary("new", at("20:00")), summary("old", "2026-12-28T20:00:00Z")] } = {}) {
    let items = nights;
    // jsdom has no layout: sizes stay 0.
    vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
    fakeSocket();
    const calls = fakeFetch(({ path, method }) => {
      if (path === "/system/info") return json({ apiVersion: "1.0.0", instance: { name: "a" } });
      if (path === "/system/principal") return json({ scope });
      if (path === "/system/time") return json({ timezone: "Europe/Berlin" });
      if (path === "/notifications/channels") return json({ items: [{ enabled }] });
      if (path === "/notifications/reports") {
        if (method === "GET") return json({ items });
        items = [summary("closed", at("22:30")), ...items];
        return json({ ...report, id: "closed" }, 201);
      }
      if (method === "DELETE") {
        items = items.filter((night) => !path.endsWith(night.id));
        return new Response(null, { status: 204 });
      }
      if (path === "/notifications/reports/old") return json({ ...report, id: "old", details: undefined });
      if (path.startsWith("/notifications/reports/")) return json(report);
      return json({});
    });
    await session.refresh();
    render(Reports);
    return calls;
  }

  afterEach(async () => {
    cleanup();
    navigate("/sequence/reports", { replace: true });
    await session.logout();
    vi.unstubAllGlobals();
  });

  it("shows the newest night, then an older one without details", async () => {
    await setup();
    expect(await screen.findByText("What the time went into")).toBeTruthy();
    expect(screen.getAllByText("6 times, 10 min 00 s on average")).toHaveLength(1);
    expect(screen.getByText("Blurred, few stars", { selector: "td" })).toBeTruthy();
    await fireEvent.click(screen.getByRole("button", { name: "Older night" }));
    expect(await screen.findByText(/written by an older version/)).toBeTruthy();
    expect(location.hash).toBe("#/sequence/reports?id=old");
  });

  it("asks before it deletes, and shows the next night", async () => {
    const calls = await setup();
    await fireEvent.click(await screen.findByRole("button", { name: "Delete report" }));
    expect(await screen.findByText(/The image files stay/)).toBeTruthy();
    expect(calls.some((call) => call.method === "DELETE")).toBe(false);
    await fireEvent.click(screen.getAllByRole("button", { name: "Delete report", hidden: true })[1]!);
    await waitFor(() => expect(calls.some((call) => call.method === "DELETE" && call.path.endsWith("/new"))).toBe(true));
    expect(await screen.findByText(/written by an older version/)).toBeTruthy();
  });

  it("says why it cannot send", async () => {
    await setup({ enabled: false });
    expect(await screen.findByText(/add a channel first/, { selector: "p" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "Send to channels" }).getAttribute("aria-disabled")).toBe("true");
  });

  it("says what a reader may not do", async () => {
    await setup({ scope: "read" });
    expect(await screen.findByText(/needs more rights/, { selector: "p" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "Delete report" }).getAttribute("aria-disabled")).toBe("true");
  });

  it("is empty before the first night and follows a new report", async () => {
    const calls = await setup({ nights: [] });
    expect(await screen.findByText("No night report yet.")).toBeTruthy();
    await waitFor(() => expect(FakeSocket.all.length).toBeGreaterThan(0));
    const before = calls.filter((call) => call.path === "/notifications/reports").length;
    FakeSocket.last.hello();
    FakeSocket.last.event(11, "report.created", {});
    await waitFor(() => expect(calls.filter((call) => call.path === "/notifications/reports").length).toBeGreaterThan(before));
  });
});
