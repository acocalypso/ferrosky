// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// The run on screen: the running one from the event journal, else a stored report.

import { ApiProblem, api, unwrap, type Schemas } from "$core/api";
import type { ServerEvent } from "$core/events";
import { applyEvent, emptyRun, fromReport, type Report, type Run } from "./run";

export interface View {
  job: Schemas["Job"] | null;
  run: Run | null;
  report: Report | null;
}

const TOPICS = "autofocus.point,autofocus.fit";
const PAGE = 1000;

async function replay(id: string, signal: AbortSignal): Promise<Run> {
  let run = emptyRun(id);
  let after = 0;
  for (let page = 0; page < 20; page += 1) {
    const body = await unwrap(
      api.GET("/events", { params: { query: { after, topics: TOPICS, limit: PAGE, wait: 0 } }, signal }),
    );
    for (const event of body.events as unknown as ServerEvent[]) {
      if ((event.data as { runId?: string }).runId === id) run = applyEvent(run, event.topic, event.data);
    }
    if (body.events.length < PAGE) break;
    after = body.lastSeq;
  }
  return run;
}

/** `chosen` shows that stored report instead of the current or latest run. */
export async function load(chosen: string | null, signal: AbortSignal): Promise<View> {
  const jobs = await unwrap(
    api.GET("/jobs", { params: { query: { state: "running", kind: "autofocus.run" } }, signal }),
  );
  const job = jobs.items[0] ?? null;
  if (job && !chosen) return { job, run: await replay(job.id, signal), report: null };
  try {
    const report = chosen
      ? await unwrap(api.GET("/autofocus/reports/{id}", { params: { path: { id: chosen } }, signal }))
      : await unwrap(api.GET("/autofocus/reports/latest", { signal }));
    return { job, run: fromReport(report), report };
  } catch (error) {
    if (!(error instanceof ApiProblem) || error.status !== 404) throw error;
    return { job, run: null, report: null };
  }
}

/** A live event; `undefined` reloads. */
export function reduce(view: View, event: ServerEvent): View | undefined {
  const data = event.data as { id?: string; kind?: string; runId?: string; progress?: Schemas["JobProgress"] };
  if (event.topic === "job.finished") return data.kind === "autofocus.run" ? undefined : view;
  if (event.topic === "job.progress") {
    if (!view.job || data.id !== view.job.id || !data.progress) return view;
    return { ...view, job: { ...view.job, progress: data.progress } };
  }
  // A stored report is on screen: only the running state matters.
  if (view.job && view.report) return view;
  if (!view.job || !view.run || data.runId !== view.run.id) return undefined;
  return { ...view, run: applyEvent(view.run, event.topic, event.data) };
}
