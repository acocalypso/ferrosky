// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// Finds the session of this daemon after a reload and follows it. The event journal brings the
// earlier measurements back.

import { ApiProblem, api, unwrap } from "$core/api";
import type { ServerEvent } from "$core/events";
import { EMPTY, apply, type Session, type View } from "./model";

const KEY = "ferrosky.polar.session";
const PAGE = 1000;

export function remember(id: string | null): void {
  try {
    if (id) sessionStorage.setItem(KEY, id);
    else sessionStorage.removeItem(KEY);
  } catch {
    // Not remembered: only a finished result is lost on reload.
  }
}

function remembered(): string | null {
  try {
    return sessionStorage.getItem(KEY);
  } catch {
    return null;
  }
}

const sessionOf = (data: unknown): string | undefined => (data as { sessionId?: string }).sessionId;

async function journal(signal: AbortSignal): Promise<{ events: ServerEvent[]; skewMs: number }> {
  const events: ServerEvent[] = [];
  let after = 0;
  let skewMs = 0;
  for (let page = 0; page < 20; page += 1) {
    const answer = await api.GET("/events", {
      params: { query: { after, topics: "polar.*", limit: PAGE, wait: 0 } },
      signal,
    });
    const body = await unwrap(Promise.resolve(answer));
    const date = Date.parse(answer.response.headers.get("date") ?? "");
    if (!Number.isNaN(date)) skewMs = date - Date.now();
    events.push(...(body.events as unknown as ServerEvent[]));
    if (body.events.length < PAGE) break;
    after = body.lastSeq;
  }
  return { events, skewMs };
}

type Answer = Promise<{ data?: Session; error?: unknown; response: Response }>;

const orNone = async (answer: Answer): Promise<Session | null> => {
  try {
    return await unwrap(answer);
  } catch (error) {
    if (error instanceof ApiProblem && error.status === 404) return null;
    throw error;
  }
};

/** The session that runs, else the finished one this browser tab has watched. */
async function current(signal: AbortSignal): Promise<Session | null> {
  const active = await orNone(api.GET("/polar-alignment/sessions/active", { signal }));
  const id = remembered();
  if (active || !id) return active;
  return orNone(api.GET("/polar-alignment/sessions/{id}", { params: { path: { id } }, signal }));
}

export async function load(signal: AbortSignal): Promise<View> {
  const { events, skewMs } = await journal(signal);
  const session = await current(signal);
  if (!session) {
    remember(null);
    return { ...EMPTY, skewMs };
  }
  remember(session.id);
  let view: View = { ...EMPTY, skewMs, session: { ...session, measurement: null } };
  for (const event of events) {
    if (sessionOf(event.data) === session.id) {
      view = apply(view, event.topic, event.data, Date.parse(event.at));
    }
  }
  return { ...view, session };
}

/** A live event; `undefined` reloads because another session has started. */
export function reduce(view: View, event: ServerEvent): View | undefined {
  if (sessionOf(event.data) !== view.session?.id) {
    return event.topic === "polar.step" || event.topic === "polar.progress" ? undefined : view;
  }
  return apply(view, event.topic, event.data, Date.parse(event.at));
}
