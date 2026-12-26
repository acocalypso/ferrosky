// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// One shared WebSocket for the whole page (API.md section 7).

import { ApiProblem, getToken, type Schemas } from "./api";
import { apiBase } from "./daemon";

export type ServerEvent = Schemas["EventFrame"];
export type EventHandler = (event: ServerEvent) => void;

/** Topics the server only sends when they are named exactly. */
const OPT_IN = new Set(["log", "guider.frame", "plugin.log", "liveView.frame"]);
// A silent network shows as offline after 10 s; until then the page shows old readings as live.
const PING_AFTER_MS = 5_000;
const DEAD_AFTER_MS = 5_000;
const HELLO_TIMEOUT_MS = 10_000;
const MAX_BACKOFF_MS = 15_000;

interface Subscription {
  topics: readonly string[];
  handler: EventHandler;
}

interface Pending {
  resolve: () => void;
  reject: (problem: ApiProblem) => void;
}

const subscriptions = new Set<Subscription>();
const counts = new Map<string, number>();
const resyncHandlers = new Set<() => void>();
const connectionHandlers = new Set<(connected: boolean) => void>();
const pending = new Map<string, Pending>();

let wanted = false;
let socket: WebSocket | null = null;
let ready = false;
let attempts = 0;
let nextId = 0;
let lastSeq: number | null = null;
let sessionId: string | null = null;
/** A connection was established or has failed before: the next hello means "reload". */
let seen = false;
/** Id of the first subscription. What was loaded before its answer may miss an event. */
let firstSubscription: string | null = null;
let retryTimer: ReturnType<typeof setTimeout> | undefined;
let aliveTimer: ReturnType<typeof setTimeout> | undefined;

function call<A extends unknown[]>(handler: (...args: A) => void, ...args: A): void {
  try {
    handler(...args);
  } catch (error) {
    console.error("event handler failed", error);
  }
}

function matches(patterns: readonly string[], topic: string): boolean {
  return patterns.some(
    (p) => p === topic || (!OPT_IN.has(topic) && p.endsWith("*") && topic.startsWith(p.slice(0, -1))),
  );
}

function transmit(message: Record<string, unknown>): void {
  if (socket && ready) socket.send(JSON.stringify(message));
}

function watch(delay: number, expired: () => void): void {
  clearTimeout(aliveTimer);
  aliveTimer = setTimeout(expired, delay);
}

/** Ping after silence; drop the socket when nothing answers. */
function probe(deadline = DEAD_AFTER_MS): void {
  transmit({ op: "ping", id: String(++nextId) });
  watch(deadline, lost);
}

function open(): void {
  clearTimeout(retryTimer);
  retryTimer = undefined;
  if (!wanted || socket) return;
  const token = getToken();
  const query = token ? `?access_token=${encodeURIComponent(token)}` : "";
  let next: WebSocket;
  try {
    next = new WebSocket(`${apiBase().replace(/^http/, "ws")}/ws${query}`, "ferrosky.v1");
  } catch {
    // The exception text contains the URL with the token, so it is not logged.
    lost();
    return;
  }
  socket = next;
  next.onmessage = (event: MessageEvent) => receive(String(event.data));
  next.onclose = () => lost();
  watch(HELLO_TIMEOUT_MS, lost);
}

function release(): void {
  clearTimeout(aliveTimer);
  const old = socket;
  socket = null;
  ready = false;
  if (old) {
    old.onmessage = null;
    old.onclose = null;
    old.close();
  }
  const waiting = [...pending.values()];
  pending.clear();
  for (const p of waiting) p.reject(new ApiProblem(0, { reason: "network" }));
}

/** The connection is gone: report it and reconnect with backoff and jitter. */
function lost(): void {
  release();
  if (!wanted) return;
  seen = true;
  const delay = Math.min(MAX_BACKOFF_MS, 500 * 2 ** attempts) * (0.5 + Math.random() / 2);
  attempts += 1;
  clearTimeout(retryTimer);
  retryTimer = setTimeout(open, delay);
  for (const handler of connectionHandlers) call(handler, false);
}

function resync(): void {
  for (const handler of resyncHandlers) call(handler);
}

function hello(frame: { sessionId: string; lastSeq: number }): void {
  ready = true;
  attempts = 0;
  // A new daemon run restarts the sequence, so the cursor means nothing there.
  if (sessionId !== frame.sessionId) lastSeq = null;
  sessionId = frame.sessionId;
  const topics = [...counts.keys()];
  if (topics.length > 0) {
    const id = String(++nextId);
    if (!seen) firstSubscription = id;
    transmit({
      op: "subscribe",
      id,
      topics,
      ...(lastSeq === null ? {} : { resumeAfter: lastSeq }),
    });
  }
  lastSeq ??= frame.lastSeq;
  const reload = seen;
  seen = true;
  for (const handler of connectionHandlers) call(handler, true);
  if (reload) resync();
}

type Control =
  | { op: "hello"; sessionId: string; lastSeq: number }
  | { op: "gap"; from: number; to: number }
  | { op: "result"; id?: string }
  | { op: "error"; id?: string; problem: { status: number } }
  | { op: "subscribed"; id?: string }
  | { op: "pong" };

function receive(text: string): void {
  watch(PING_AFTER_MS, () => probe());
  let frame: Control | ServerEvent;
  try {
    frame = JSON.parse(text) as Control | ServerEvent;
  } catch {
    return;
  }
  if ("op" in frame) {
    if (frame.op === "hello") hello(frame);
    else if (frame.op === "gap") {
      lastSeq = Math.max(lastSeq ?? 0, frame.to);
      resync();
    } else if (frame.op === "subscribed") {
      if (firstSubscription === null || frame.id !== firstSubscription) return;
      firstSubscription = null;
      resync();
    } else if (frame.op === "result" || frame.op === "error") {
      const waiting = frame.id === undefined ? undefined : pending.get(frame.id);
      if (!waiting) return;
      pending.delete(frame.id as string);
      if (frame.op === "result") waiting.resolve();
      else waiting.reject(ApiProblem.from(frame.problem.status, frame.problem));
    }
    return;
  }
  lastSeq = Math.max(lastSeq ?? 0, frame.seq);
  for (const s of subscriptions) {
    if (matches(s.topics, frame.topic)) call(s.handler, frame);
  }
}

/** Open the shared socket and keep it open. Called by the session. */
export function connect(): void {
  if (wanted) return;
  wanted = true;
  open();
}

/** Close the socket (logout). Subscriptions stay registered for the next `connect`. */
export function disconnect(): void {
  wanted = false;
  clearTimeout(retryTimer);
  retryTimer = undefined;
  release();
  attempts = 0;
  lastSeq = null;
  sessionId = null;
}

/** Receive the events of `topics` (`*` suffix wildcard). Returns the unsubscribe function. */
export function subscribe(topics: readonly string[], handler: EventHandler): () => void {
  const entry: Subscription = { topics: [...new Set(topics)], handler };
  subscriptions.add(entry);
  const added = entry.topics.filter((topic) => {
    const count = counts.get(topic) ?? 0;
    counts.set(topic, count + 1);
    return count === 0;
  });
  if (added.length > 0) transmit({ op: "subscribe", id: String(++nextId), topics: added });
  return () => {
    if (!subscriptions.delete(entry)) return;
    const removed = entry.topics.filter((topic) => {
      const count = (counts.get(topic) ?? 1) - 1;
      if (count > 0) counts.set(topic, count);
      else counts.delete(topic);
      return count <= 0;
    });
    if (removed.length > 0) transmit({ op: "unsubscribe", id: String(++nextId), topics: removed });
  };
}

/** Called when events may have been missed (gap or reconnect): reload snapshots. */
export function onResync(handler: () => void): () => void {
  resyncHandlers.add(handler);
  return () => void resyncHandlers.delete(handler);
}

/** Called with `true` on every hello and `false` on every lost or failed connection. */
export function onConnection(handler: (connected: boolean) => void): () => void {
  connectionHandlers.add(handler);
  return () => void connectionHandlers.delete(handler);
}

/**
 * Hold-to-move command (`mount.jog`). Repeat every 500 ms while held; rate 0 stops.
 * Rejects when the daemon refuses it or there is no connection.
 */
export function jog(direction: Schemas["PulseDirectionDto"], rateDegS: number): Promise<void> {
  if (!socket || !ready) return Promise.reject(new ApiProblem(0, { reason: "network" }));
  const id = String(++nextId);
  return new Promise((resolve, reject) => {
    pending.set(id, { resolve, reject });
    transmit({ op: "mount.jog", id, direction, rateDegS });
  });
}

/** Reconnect at once, or check that an open socket still answers. */
function wake(): void {
  if (!wanted) return;
  if (!socket) open();
  else if (ready) probe(3_000);
}

globalThis.addEventListener("online", wake);
globalThis.document?.addEventListener("visibilitychange", () => {
  if (document.visibilityState === "visible") wake();
});
