// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// What the screen knows about a polar alignment session, folded from its snapshot and events.

import type { Schemas } from "$core/api";

export type Session = Schemas["PolarSessionDto"];
export type Measurement = Schemas["PolarMeasurementEvent"];

export interface Sample {
  m: Measurement;
  /** When the daemon measured it, in milliseconds of its clock. */
  at: number;
}

export interface View {
  session: Session | null;
  /** The latest measurement with errors; it stays while later frames fail. */
  good: Sample | null;
  /** The latest usable measurements, oldest first, for the way to the pole. */
  trail: Measurement[];
  /** The latest measurement of any status. */
  last: Sample | null;
  /** Seconds between the last two measurements. */
  gapS: number | null;
  /** Daemon clock minus browser clock, milliseconds. */
  skewMs: number;
}

export const EMPTY: View = { session: null, good: null, trail: [], last: null, gapS: null, skewMs: 0 };

/** Measurements that the target view keeps. */
const TRAIL = 40;

/** The view after one `polar.*` event of its session. */
export function apply(view: View, topic: string, data: unknown, at: number): View {
  const session = view.session;
  if (!session) return view;
  switch (topic) {
    case "polar.step": {
      const e = data as Schemas["PolarStepEvent"];
      return { ...view, session: { ...session, step: e.step, index: e.index } };
    }
    case "polar.progress": {
      const e = data as Schemas["PolarProgressEvent"];
      if (session.status === "ended") return view;
      const status = e.status === "paused" ? "paused" : "running";
      return { ...view, session: { ...session, status, progress: e } };
    }
    case "polar.measurement": {
      const m = data as Measurement;
      if (view.last && m.sampleIndex <= view.last.m.sampleIndex) return view;
      const sample = { m, at };
      const usable =
        m.status === "valid" &&
        m.azimuthErrorArcmin != null &&
        m.altitudeErrorArcmin != null &&
        m.totalErrorArcmin != null;
      return {
        ...view,
        session: { ...session, measurement: m },
        last: sample,
        good: usable ? sample : view.good,
        trail: usable ? [...view.trail, m].slice(-TRAIL) : view.trail,
        gapS: view.last ? (at - view.last.at) / 1000 : null,
      };
    }
    case "polar.adjusterStep":
      return { ...view, session: { ...session, adjuster: data as Schemas["PolarAdjusterStepEvent"] } };
    case "polar.frame":
      return { ...view, session: { ...session, frame: data as Schemas["PolarFrameEvent"] } };
    case "polar.ended": {
      const ended = data as Schemas["PolarEndedEvent"];
      return { ...view, session: { ...session, status: "ended", step: "finished", ended } };
    }
    default:
      return view;
  }
}

/** The steps that the method of a session goes through. */
export function stepsOf(session: Session | null): Session["step"][] {
  return session?.method === "pole"
    ? ["measuring1", "measuring2", "adjusting"]
    : ["measuring1", "measuring2", "measuring3", "adjusting"];
}

/** Why the shown errors must not be acted on, or `null` when they are current. */
export type Stale = "waiting" | "offline" | "paused" | "failed" | "unstable" | "old";

export function staleness(view: View, now: number, online: boolean): Stale | null {
  if (!view.good) return "waiting";
  if (!online) return "offline";
  if (view.session?.status === "paused") return "paused";
  const progress = view.session?.progress?.status;
  if (view.last?.m.status === "captureFailed" || progress === "captureFailed" || progress === "retryingReference") {
    return "failed";
  }
  if (view.last?.m.status === "unstable") return "unstable";
  return ageS(view, now) > Math.max(12, (view.gapS ?? 0) * 3) ? "old" : null;
}

export function ageS(view: View, now: number): number {
  return view.good ? Math.max(0, (now + view.skewMs - view.good.at) / 1000) : 0;
}
