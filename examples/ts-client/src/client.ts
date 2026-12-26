// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// A small typed client: GET by path, jobs to their end, and the event stream.
import { on } from "node:events";
import WebSocket from "ws";
import type { components, paths } from "./api.js";

export type Schemas = components["schemas"];
type Json<T> = T extends { content: { "application/json": infer Value } } ? Value : never;
type Ok<T> = T extends { responses: { 200: infer Response } } ? Json<Response> : never;
/** Paths that can be read with GET. */
export type Readable = { [P in keyof paths]: paths[P] extends { get: object } ? P : never }[keyof paths];
export type Answer<P extends Readable> = Ok<paths[P]["get"]>;

const root = (process.env.FERROSKY_URL || "http://127.0.0.1:7420").replace(/\/$/, "");
const base = new URL(`${root}/api/v1/`);
if (base.protocol !== "http:" && base.protocol !== "https:") {
  throw new Error("FERROSKY_URL must be an HTTP(S) daemon root URL");
}
const token = process.env.FERROSKY_TOKEN;
const authorization = token ? { Authorization: `Bearer ${token}` } : undefined;

/** An answer that is not a success, with the problem the daemon sent. */
export class ProblemError extends Error {
  constructor(readonly problem: Schemas["Problem"]) {
    super(`${problem.status} ${problem.title}: ${problem.detail ?? ""}`);
  }
}

export async function send(method: string, path: string, body?: unknown, waitS = 0): Promise<Response> {
  const response = await fetch(new URL(path.replace(/^\//, ""), base), {
    method,
    headers: {
      ...authorization,
      ...(body === undefined ? {} : { "Content-Type": "application/json" }),
      ...(waitS ? { Prefer: `wait=${waitS}` } : {}),
    },
    body: body === undefined ? undefined : JSON.stringify(body),
    signal: AbortSignal.timeout(60_000),
  });
  if (!response.ok) throw new ProblemError((await response.json()) as Schemas["Problem"]);
  return response;
}

export async function get<P extends Readable>(path: P, query?: Record<string, string>): Promise<Answer<P>> {
  const search = query ? `?${new URLSearchParams(query)}` : "";
  return (await (await send("GET", `${path}${search}`)).json()) as Answer<P>;
}

/** Start a job and follow it to its end. */
export async function job(method: "POST" | "PUT", path: string, body: unknown, limitS = 120): Promise<Schemas["Job"]> {
  const deadline = Date.now() + limitS * 1000;
  let current = (await (await send(method, path, body, 10)).json()) as Schemas["Job"];
  while (current.state === "queued" || current.state === "running") {
    if (Date.now() > deadline) throw new Error(`Job ${current.id} did not finish in ${limitS} s`);
    current = (await (await send("GET", `jobs/${current.id}`, undefined, 10)).json()) as Schemas["Job"];
  }
  if (current.state !== "succeeded") throw new Error(`Job ${current.kind} ${current.state}: ${current.error?.detail ?? ""}`);
  return current;
}

/** Events of `topics` from `resumeAfter` on, until the caller stops or `limitS` passes. */
export async function* events(topics: string[], resumeAfter: number, limitS: number): AsyncGenerator<Schemas["EventFrame"]> {
  const url = new URL("ws", base);
  url.protocol = base.protocol === "https:" ? "wss:" : "ws:";
  const socket = new WebSocket(url, "ferrosky.v1", { headers: authorization, handshakeTimeout: 5_000 });
  const messages = on(socket, "message", { close: ["close"], signal: AbortSignal.timeout(limitS * 1000) });
  socket.on("open", () => {
    const subscribe: Schemas["ClientMsg"] = { op: "subscribe", id: "example", topics, resumeAfter };
    socket.send(JSON.stringify(subscribe));
  });
  try {
    for await (const [data] of messages) {
      const frame = JSON.parse(String(data)) as Schemas["EventFrame"] | Schemas["ServerControl"];
      // A gap means that events were missed: read the snapshots again.
      if ("op" in frame && frame.op === "gap") throw new Error(`Missed events ${frame.from} to ${frame.to}`);
      if ("seq" in frame) yield frame;
    }
  } finally {
    socket.on("error", () => {});
    socket.close();
  }
}
