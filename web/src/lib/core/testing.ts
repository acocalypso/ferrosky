// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// Fake `fetch` and `WebSocket` for the tests.

import { vi } from "vitest";

export interface Call {
  method: string;
  url: string;
  path: string;
  authorization: string | null;
  body: unknown;
  signal: AbortSignal;
}

export type Route = (call: Call) => Response | Promise<Response>;

export function json(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "Content-Type": "application/json" },
  });
}

export function problem(status: number, extra: Record<string, unknown> = {}): Response {
  return json({ status, title: "x", code: "x", ...extra }, status);
}

/** JSON as a value, a form as its text. */
function parsed(text: string): unknown {
  try {
    return JSON.parse(text);
  } catch {
    return text;
  }
}

/** Replace `fetch`; returns the recorded calls. */
export function fakeFetch(route: Route): Call[] {
  const calls: Call[] = [];
  vi.stubGlobal("fetch", async (request: Request) => {
    const text = await request.clone().text();
    const call: Call = {
      method: request.method,
      url: request.url,
      path: new URL(request.url).pathname.replace("/api/v1", ""),
      authorization: request.headers.get("Authorization"),
      body: text ? parsed(text) : null,
      signal: request.signal,
    };
    calls.push(call);
    return new Promise<Response>((resolve, reject) => {
      const abort = () => reject(new DOMException("aborted", "AbortError"));
      if (request.signal.aborted) return abort();
      request.signal.addEventListener("abort", abort);
      Promise.resolve(route(call)).then(resolve, reject);
    });
  });
  return calls;
}

export class FakeSocket {
  static all: FakeSocket[] = [];
  static get last(): FakeSocket {
    const socket = FakeSocket.all.at(-1);
    if (!socket) throw new Error("no socket");
    return socket;
  }

  onmessage: ((event: { data: string }) => void) | null = null;
  onclose: (() => void) | null = null;
  sent: Record<string, unknown>[] = [];
  closed = false;

  constructor(
    readonly url: string,
    readonly protocol: string,
  ) {
    FakeSocket.all.push(this);
  }

  send(text: string): void {
    this.sent.push(JSON.parse(text) as Record<string, unknown>);
  }
  close(): void {
    this.closed = true;
  }
  receive(frame: unknown): void {
    this.onmessage?.({ data: JSON.stringify(frame) });
  }
  hello(sessionId = "s1", lastSeq = 10): void {
    this.receive({ op: "hello", sessionId, lastSeq });
  }
  event(seq: number, topic: string, data: Record<string, unknown> = {}): void {
    this.receive({ seq, at: "2026-12-22T00:00:00Z", topic, data });
  }
  drop(): void {
    this.onclose?.();
  }
}

export function fakeSocket(): void {
  FakeSocket.all = [];
  vi.stubGlobal("WebSocket", FakeSocket);
}

/** Let pending promises run (also with fake timers). */
export async function flush(): Promise<void> {
  for (let i = 0; i < 50; i++) await vi.advanceTimersByTimeAsync(0);
}
