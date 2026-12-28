// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
import { expect, test } from "vitest";
import type { Schemas } from "$core/api";
import type { Night } from "../targets/logic";
import { altitudeAt, chartRange, leftOut, lines, marks, moonCurve, planned, risen, type Visit } from "./nightplan";

const HOUR = 3_600_000;
const at = (time: string) => `2027-01-15T${time}:00Z`;
const visit = (targetId: string, start: string, end: string, events: Visit["events"] = []): Visit => ({
  kind: "visit",
  targetId,
  projectId: "p",
  start: at(start),
  end: at(end),
  frames: [],
  events,
});
const plan = (blocks: Schemas["Preview"]["blocks"], rejections: Schemas["RejectionRow"][] = []) =>
  ({ blocks, first: { rejections }, progress: {}, estimates: [] }) as unknown as Schemas["Preview"];

test("the chart spans dusk to dawn and every visit", () => {
  const night = { civil: { falling: [at("17:00")], rising: [at("06:00"), at("22:00")] } } as unknown as Night;
  const range = chartRange(plan([visit("a", "18:00", "23:00")]), night);
  expect(range).toEqual({ start: Date.parse(at("17:00")), end: Date.parse(at("23:00")) });
  expect(chartRange(plan([]), null)).toBeNull();
});

test("short waits are no line, and a target counts once", () => {
  const wait = (start: string, end: string) => ({ kind: "wait" as const, reason: "twilight" as const, start: at(start), end: at(end) });
  const night = plan([wait("17:00", "18:00"), visit("a", "18:00", "19:00"), wait("19:00", "19:01"), visit("b", "19:01", "20:00"), visit("a", "20:00", "21:00")]);
  expect(lines(night)).toHaveLength(4);
  expect(planned(night)).toEqual(["a", "b"]);
});

test("a curve is cut at the horizon", () => {
  const curve = [[0, -10], [10, 10], [20, 30], [30, -30]] as const;
  expect(altitudeAt(curve, 5)).toBe(0);
  expect(risen(curve, { start: 0, end: 30 })).toEqual([[[5, 0], [10, 10], [20, 30], [25, 0]]]);
  expect(risen(curve, { start: 12, end: 18 })).toEqual([[[12, 14], [18, 26]]]);
});

test("the Moon is followed across 0 h of right ascension", () => {
  const range = { start: 0, end: 6 * HOUR };
  const fixes = [
    { ms: 0, raDeg: 358, decDeg: 0 },
    { ms: 6 * HOUR, raDeg: 1, decDeg: 1 },
  ];
  const curve = moonCurve(fixes, { latitudeDeg: 48, longitudeDeg: 11, horizon: [] }, range);
  expect(curve).toHaveLength(37);
  // No jump: the sky turns at most 2.5 degrees in ten minutes.
  curve.slice(1).forEach(([, altitude], i) => expect(Math.abs(altitude - curve[i]![1])).toBeLessThan(2.6));
});

test("only targets without a visit are left out, with one reason each", () => {
  const target = (id: string) => ({ id, name: id, enabled: true });
  const projects = [
    { id: "p", enabled: true, targets: [target("a"), target("b"), target("c")] },
    { id: "q", enabled: false, targets: [target("d")] },
  ] as unknown as Schemas["Project"][];
  const rows = [
    { projectId: "p", targetId: "a", reason: { kind: "visibleLater", at: at("18:00") } },
    { projectId: "p", targetId: "b", goalId: "g", reason: { kind: "moon" } },
    { projectId: "p", targetId: "b", reason: { kind: "notVisible" } },
    { projectId: "p", targetId: "c", reason: { kind: "twilight" } },
  ] as unknown as Schemas["RejectionRow"][];
  expect(leftOut(plan([visit("a", "18:00", "19:00")], rows), projects)).toEqual([
    { id: "b", name: "b", reason: { kind: "notVisible" } },
    { id: "c", name: "c", reason: null },
  ]);
});

test("marks show focusing and flips, not filter changes", () => {
  const events = [{ filterChange: at("18:10") }, { refocus: at("18:20") }, { meridianFlip: at("18:30") }];
  expect(marks(visit("a", "18:00", "19:00", events)).map((m) => m.kind)).toEqual(["focus", "flip"]);
});
