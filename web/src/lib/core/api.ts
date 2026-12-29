// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import createClient from "openapi-fetch";
import type { components, paths } from "./api.d";
import { apiBase, daemonUrl } from "./daemon";

export type Schemas = components["schemas"];
export type Scope = Schemas["Scope"];

const TIMEOUT_MS = 30_000;
const IMAGE_TIMEOUT_MS = 60_000;
/** A package of 256 MiB over a slow wireless network. */
const UPLOAD_TIMEOUT_MS = 1_800_000;

let token: { value: string; daemon: string } | null = null;
let unauthorized: () => void = () => {};

/** Token for the daemon that issued it; `null` for a trusted loopback daemon. */
export function setToken(value: string | null, daemon = daemonUrl()): void {
  token = value === null ? null : { value, daemon };
}

/** The token of the current daemon; never the token of another address. */
export function getToken(): string | null {
  return token !== null && token.daemon === daemonUrl() ? token.value : null;
}

/** Called when the daemon answers 401 to a request made with the current token. */
export function onUnauthorized(handler: () => void): void {
  unauthorized = handler;
}

interface ProblemInit {
  reason?: string | undefined;
  args?: Record<string, string> | undefined;
  requiredScope?: Scope | undefined;
  code?: string | undefined;
  detail?: string | undefined;
  errors?: RefusedValue[] | undefined;
}

/** One entry of `errors` in a `validation-failed` problem. */
export interface RefusedValue {
  pointer: string;
  message: string;
  reason?: string | null;
  reasonArgs?: Record<string, string>;
}

/** A failed request. `status` 0 means the daemon gave no usable answer. */
export class ApiProblem extends Error {
  status: number;
  reason?: string | undefined;
  args?: Record<string, string> | undefined;
  requiredScope?: Scope | undefined;
  code?: string | undefined;
  detail?: string | undefined;
  /** The refused values of a request, empty for any other failure. */
  errors: RefusedValue[];

  constructor(status: number, init: ProblemInit = {}) {
    super(init.detail ?? init.reason ?? `HTTP ${status}`);
    this.name = "ApiProblem";
    this.status = status;
    this.reason = init.reason;
    this.args = init.args;
    this.requiredScope = init.requiredScope;
    this.code = init.code;
    this.detail = init.detail;
    this.errors = init.errors ?? [];
  }

  /** Build from a response body: a problem object, its JSON text, or anything else. */
  static from(status: number, body: unknown): ApiProblem {
    let value = body;
    if (typeof value === "string") {
      try {
        value = JSON.parse(value);
      } catch {
        return new ApiProblem(status);
      }
    }
    if (typeof value !== "object" || value === null) return new ApiProblem(status);
    const p = value as Record<string, unknown>;
    const text = (v: unknown) => (typeof v === "string" ? v : undefined);
    const args =
      typeof p.reasonArgs === "object" && p.reasonArgs !== null
        ? Object.fromEntries(Object.entries(p.reasonArgs).map(([k, v]) => [k, String(v)]))
        : undefined;
    return new ApiProblem(status, {
      reason: text(p.reason),
      args,
      requiredScope: text(p.requiredScope) as Scope | undefined,
      code: text(p.code),
      detail: text(p.detail) ?? text(p.title),
      errors: Array.isArray(p.errors) ? p.errors.filter((e) => typeof e?.pointer === "string" && typeof e?.message === "string") : [],
    });
  }
}

/** `fetch` with the token, a timeout and the body read before the timer stops. */
async function send(input: Request, timeoutMs = TIMEOUT_MS, ownsSession = true): Promise<Response> {
  const used = getToken();
  const headers = new Headers(input.headers);
  // A request built for a previous address must not carry the current daemon's token.
  if (used && input.url.startsWith(`${apiBase()}/`)) headers.set("Authorization", `Bearer ${used}`);
  const wait = /wait=(\d+)/.exec(headers.get("Prefer") ?? "");
  const limit = wait ? Math.max(timeoutMs, Number(wait[1]) * 1000 + TIMEOUT_MS) : timeoutMs;

  const controller = new AbortController();
  const abort = () => controller.abort(input.signal.reason);
  if (input.signal.aborted) abort();
  else input.signal.addEventListener("abort", abort, { once: true });
  let timedOut = false;
  const timer = setTimeout(() => {
    timedOut = true;
    controller.abort();
  }, limit);

  try {
    const response = await fetch(new Request(input, { headers, signal: controller.signal }));
    const empty = [101, 204, 205, 304].includes(response.status);
    const body = empty ? null : await response.arrayBuffer();
    if (response.status === 401 && ownsSession && used === getToken() && !input.url.endsWith("/system/access/login")) {
      unauthorized();
    }
    return new Response(body, { status: response.status, headers: response.headers });
  } catch (error) {
    if (timedOut) throw new ApiProblem(0, { reason: "request-timeout" });
    if (input.signal.aborted) throw error;
    throw new ApiProblem(0, { reason: "network" });
  } finally {
    clearTimeout(timer);
    input.signal.removeEventListener("abort", abort);
  }
}

/** Resolves each path against the daemon address at the time of the call. */
class DaemonRequest extends Request {
  constructor(path: RequestInfo | URL, init?: RequestInit) {
    super(apiBase() + String(path), init);
  }
}

/** Typed client for API v1. Pass `signal` in the options to abort. */
export const api = createClient<paths>({
  baseUrl: "",
  Request: DaemonRequest,
  fetch: (request) => send(request),
});

/** The data of an `api` call, or throws `ApiProblem` (or the `AbortError`). */
export async function unwrap<T>(
  promise: Promise<{ data?: T; error?: unknown; response: Response }>,
): Promise<T> {
  let result;
  try {
    result = await promise;
  } catch (error) {
    // A successful status with a body that is not JSON, e.g. a proxy's HTML page.
    if (error instanceof SyntaxError) throw new ApiProblem(0, { reason: "bad-response" });
    throw error;
  }
  if (!result.response.ok) throw ApiProblem.from(result.response.status, result.error);
  return result.data as T;
}

/** An image (or other binary) by API path, fetched with the token in the header. */
export async function image(path: string, signal?: AbortSignal): Promise<Blob> {
  const relative = path.replace(/^\/api\/v1(?=\/)/, "");
  const response = await send(
    new Request(apiBase() + relative, signal ? { signal } : {}),
    IMAGE_TIMEOUT_MS,
  );
  if (!response.ok) throw ApiProblem.from(response.status, await response.text());
  return response.blob();
}

/** The diagnostics bundle (a zip). */
export async function diagnosticsBundle(options: Schemas["DiagnosticsOptions"], signal?: AbortSignal): Promise<Blob> {
  const request = new Request(`${apiBase()}/system/diagnostics`, {
    method: "POST",
    body: JSON.stringify(options),
    headers: { "Content-Type": "application/json" },
    ...(signal ? { signal } : {}),
  });
  const response = await send(request, UPLOAD_TIMEOUT_MS);
  if (!response.ok) throw ApiProblem.from(response.status, await response.text());
  return response.blob();
}

/** POST a file, or a form with files; the answer is the started job. */
export async function upload(path: string, body: FormData | Blob, signal?: AbortSignal): Promise<Schemas["Job"]> {
  const request = new Request(apiBase() + path, { method: "POST", body, ...(signal ? { signal } : {}) });
  const response = await send(request, UPLOAD_TIMEOUT_MS);
  if (!response.ok) throw ApiProblem.from(response.status, await response.text());
  return (await response.json()) as Schemas["Job"];
}

/**
 * A call of a route that the typed client does not know: the own routes of a plugin. The answer
 * comes from the plugin, so its status never ends the session.
 */
export async function pluginCall(
  method: string,
  path: string,
  body?: unknown,
  signal?: AbortSignal,
): Promise<Blob> {
  const init: RequestInit = { method, ...(signal ? { signal } : {}) };
  if (body !== undefined && body !== null) {
    init.body = JSON.stringify(body);
    init.headers = { "Content-Type": "application/json" };
  }
  const response = await send(new Request(apiBase() + path, init), IMAGE_TIMEOUT_MS, false);
  if (!response.ok) throw ApiProblem.from(response.status, await response.text());
  return response.blob();
}
