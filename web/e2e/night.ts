// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
//
// A made-up night of 9 h for the night reports: two targets, 90 frames, a flip, autofocus runs, an
// unsafe stretch and frames to look at.
import type { Page, Route } from "@playwright/test";

type Json = Record<string, unknown>;
const OPEN = Date.parse("2026-12-30T17:30:00Z");
const MINUTE = 60_000;
const iso = (minute: number) => new Date(OPEN + minute * MINUTE).toISOString();
export const LONG_TARGET = "Nordamerikanebel und Pelikannebel, Mosaik mit sehr langem Namen Teil 12";
const TARGETS = ["M 31", LONG_TARGET];

const range = (median: number) => ({ min: median * 0.8, max: median * 1.7, median, variation: 0.1 });

export function night(id: string): Json {
  const spans: Json[] = [];
  const frames: Json[] = [];
  let minute = 0;
  const spend = (kind: string, minutes: number, target?: number) => {
    spans.push({ kind, from: iso(minute), to: iso(minute + minutes), ...(target === undefined ? {} : { target }) });
    minute += minutes;
  };
  spend("devices", 18);
  for (let n = 0; n < 90; n += 1) {
    const target = n < 50 ? 0 : 1;
    if (n === 0 || n === 50) spend("centering", 5);
    if (n % 15 === 0) spend("autofocus", 3);
    if (n === 32) spend("flip", 7);
    if (n === 64) spend("unsafe", 42);
    const blurred = n === 31 || n === 63;
    const fewStars = n === 62 || n === 63;
    frames.push({
      at: iso(minute),
      target,
      filter: target === 1 ? "Ha" : (["L", "R", "G", "B"][n % 4] as string),
      exposureS: 240,
      hfrPx: blurred ? 3.4 : 2.1 + 0.3 * Math.sin(n / 6) + 0.01 * (n % 7),
      fwhmPx: 4.4,
      stars: fewStars ? 310 : 1400 - 6 * n + 20 * (n % 5),
      background: 640 + 2 * n + (n % 4) * 60,
      guidingArcsec: 0.55 + 0.1 * Math.cos(n / 5),
      blurred,
      fewStars,
    });
    spend("exposure", 4, target);
    spend(n % 5 === 4 ? "guiding" : "other", n % 5 === 4 ? 0.8 : 0.3);
  }
  spend("waiting", Math.max(1, 540 - minute));
  const time = [...new Set(spans.map((s) => s.kind as string))]
    .map((kind) => {
      const own = spans.filter((s) => s.kind === kind);
      const ms = own.reduce((sum, s) => sum + Date.parse(s.to as string) - Date.parse(s.from as string), 0);
      return { kind, seconds: ms / 1000, count: kind === "other" || kind === "waiting" ? 0 : own.length };
    })
    .sort((a, b) => b.seconds - a.seconds);
  const targets = TARGETS.map((name, target) => {
    const own = frames.filter((f) => f.target === target);
    const filters = [...new Set(own.map((f) => f.filter as string))].map((filter) => {
      const count = own.filter((f) => f.filter === filter).length;
      return { filter, frames: count, exposureS: count * 240, medianHfrPx: 2.21, medianStars: 1180 };
    });
    return { name, frames: own.length, exposureS: own.length * 240, filters };
  });
  const more = targets.map((target, index) => {
    const own = frames.filter((f) => f.target === index);
    return {
      firstAt: own[0]!.at,
      lastAt: new Date(Date.parse(own.at(-1)!.at as string) + 240_000).toISOString(),
      raDeg: index === 0 ? 10.6847 : 314.75,
      decDeg: index === 0 ? 41.269 : 44.33,
      positionAngleDeg: 35,
      quality: {},
      altitude: Array.from({ length: 55 }, (_, i) => ({
        at: iso(i * 10),
        targetDeg: index === 0 ? 78 - Math.abs(i - 9) * 1.45 : 62 - i * 1.3,
        moonDeg: -22 + i * 1.2,
      })),
      picture: true,
      history: index === 0 ? [2, 9, 16].map((days) => ({
        reportId: days === 2 ? "older" : `n${days}`,
        openedAt: iso(-days * 1440),
        frames: 40 + days,
        exposureS: 9600 + days * 240,
        medianHfrPx: days === 9 ? null : 2.4,
      })) : [],
      totalExposureS: target.exposureS * 3.5,
      totalByFilter: Object.fromEntries(target.filters.map((f) => [f.filter, f.exposureS * 3.5])),
    };
  });
  const event = (at: number, kind: string, text: string) => ({ at: iso(at), kind, text });
  return {
    id,
    openedAt: iso(0),
    closedAt: iso(minute),
    closeReason: "sequenceFinished",
    sequenceRuns: 1,
    sequenceError: null,
    totals: { images: 90, lights: 90, exposureS: 21_600, medianHfrPx: 2.21, medianStars: 1180, frameTypes: { light: 90 } },
    targets,
    guiding: { steps: 9000, rmsRa: 0.41, rmsDec: 0.38, rmsTotal: 0.56, unit: "arcsec", starLost: 1 },
    autofocus: { runs: 5, failed: 1 },
    flips: { started: 1, finished: 1, failed: 0 },
    safety: { unsafeEvents: 1, devicesLost: 0, saveFailures: 0, jobFailures: 0 },
    timeline: [
      event(98, "autofocus", "Autofocus failed: the curve has no minimum"),
      event(176, "flip", "Meridian flip finished"),
      event(338, "guidingLost", "Guide star lost: LostLock"),
      event(345, "safetyUnsafe", "The safety monitor reported unsafe conditions"),
    ],
    lastImageId: null,
    details: {
      profile: "Garten, 533 mit Refraktor",
      utcOffsetMin: 60,
      devices: ["ZWO ASI2600MM Pro", "Sky-Watcher EQ6-R Pro", "ZWO EFW 7x36", "ZWO EAF", "Pegasus Ultimate Powerbox v3"].map(
        (name, i) => ({ kind: ["camera", "mount", "filter-wheel", "focuser", "switch"][i], name }),
      ),
      time,
      yieldShare: 0.72,
      spans,
      frames,
      autofocus: [],
      quality: { hfrPx: range(2.21), fwhmPx: range(4.42) },
      targets: more,
    },
  };
}

const summary = (report: Json): Json => ({
  id: report.id,
  openedAt: report.openedAt,
  closedAt: report.closedAt,
  closeReason: report.closeReason,
  images: 90,
  exposureS: 21_600,
  targets: TARGETS,
});

/** A field of stars instead of a photo. */
const PICTURE = `<svg xmlns="http://www.w3.org/2000/svg" width="1024" height="683"><rect width="100%" height="100%" fill="#111"/>${Array.from(
  { length: 260 },
  (_, i) => `<circle cx="${(i * 397) % 1024}" cy="${(i * 263) % 683}" r="${1 + (i % 4)}" fill="#ddd"/>`,
).join("")}</svg>`;

/** Answers the routes of the reports; the older night has no details. */
export async function fakeNights(page: Page, options: { sends?: boolean } = {}): Promise<{ method: string; path: string }[]> {
  const writes: { method: string; path: string }[] = [];
  const newest = night("newest");
  // `undefined` is left out of the answer.
  const older = { ...night("older"), openedAt: iso(-2880), closedAt: iso(-2400), details: undefined };
  let nights: Json[] = [newest, older];
  const json = (route: Route, body: unknown, status = 200) => route.fulfill({ status, json: body });
  await page.route("**/api/v1/system/time", async (route) => {
    const response = await route.fetch();
    await json(route, { ...((await response.json()) as Json), timezone: "Europe/Berlin" });
  });
  await page.route("**/api/v1/notifications/**", (route) => {
    const url = new URL(route.request().url());
    const path = url.pathname.replace("/api/v1/notifications", "");
    const method = route.request().method();
    if (method !== "GET") writes.push({ method, path });
    if (path === "/channels") return json(route, { items: [{ id: "c", enabled: options.sends ?? true }] });
    if (path === "/reports") return json(route, { items: nights.map(summary), nextCursor: null });
    const id = path.split("/")[2];
    if (method === "DELETE") {
      nights = nights.filter((one) => one.id !== id);
      return route.fulfill({ status: 204 });
    }
    if (path.endsWith("/send")) {
      const result = { delivered: ["c"], failed: [] };
      return json(route, { id: "j", kind: "notifications.send-report", state: "succeeded", progress: {}, resources: [], result }, 202);
    }
    if (path.includes("/pictures/")) return route.fulfill({ contentType: "image/svg+xml", body: PICTURE });
    if (url.searchParams.get("format") === "html") {
      return route.fulfill({ contentType: "text/html; charset=utf-8", body: `<!doctype html><h1>Report ${url.searchParams.get("lang")}</h1>` });
    }
    const found = nights.find((one) => one.id === id);
    return found ? json(route, found) : json(route, { status: 404, title: "x", code: "x" }, 404);
  });
  return writes;
}
