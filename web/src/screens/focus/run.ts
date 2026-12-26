// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// One autofocus run, live from events or finished from its report.

import type { Schemas } from "$core/api";

export type Point = Schemas["FocusPoint"];
export type Step = Schemas["FocusStep"];
export type Report = Schemas["RunReport"];

export interface Run {
  id: string;
  points: Point[];
  steps: Step[];
  fit: Schemas["FocusFit"] | null;
  /** `[position, value]` of the fitted curve. */
  curve: [number, number][];
}

export const emptyRun = (id: string): Run => ({ id, points: [], steps: [], fit: null, curve: [] });

export function fromReport(report: Report): Run {
  return {
    id: report.id,
    points: report.points,
    steps: report.steps ?? [],
    fit: report.fit ?? null,
    curve: (report.curve?.samples ?? []) as [number, number][],
  };
}

/** `run` after an `autofocus.point` or `autofocus.fit` event; unchanged for a known point. */
export function applyEvent(run: Run, topic: string, data: unknown): Run {
  if (topic === "autofocus.point") {
    const { point, step } = data as Schemas["FocusPointEvent"];
    const known = step
      ? run.steps.some((s) => s.index === step.index)
      : run.points.some((p) => p.position === point.position && p.value === point.value);
    if (known) return run;
    return { ...run, points: [...run.points, point], steps: step ? [...run.steps, step] : run.steps };
  }
  if (topic === "autofocus.fit") {
    const { fit, curve } = data as Schemas["FocusFitEvent"];
    return { ...run, fit, curve: (curve?.samples ?? []) as [number, number][] };
  }
  return run;
}

export interface Plot {
  x: (position: number) => number;
  y: (value: number) => number;
  positions: [number, number];
  values: [number, number];
}

/** Maps positions and values into a `width` x `height` box with room for the labels. */
export function plot(run: Run, width: number, height: number): Plot | null {
  const all: [number, number][] = [...run.points.map((p): [number, number] => [p.position, p.value]), ...run.curve];
  if (all.length === 0) return null;
  let [left, right] = [Math.min(...all.map((a) => a[0])), Math.max(...all.map((a) => a[0]))];
  let [low, high] = [Math.min(...all.map((a) => a[1])), Math.max(...all.map((a) => a[1]))];
  if (left === right) [left, right] = [left - 1, right + 1];
  const pad = (high - low) * 0.1 || 1;
  [low, high] = [Math.max(0, low - pad), high + pad];
  return {
    x: (position) => 44 + ((position - left) / (right - left)) * (width - 56),
    y: (value) => height - 24 - ((value - low) / (high - low)) * (height - 36),
    positions: [left, right],
    values: [low, high],
  };
}
