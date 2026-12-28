// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import {
  ApiProblem,
  api,
  getToken,
  onUnauthorized,
  setToken,
  unwrap,
  type Schemas,
  type Scope,
} from "./api";
import { apiBase, daemonUrl, hasDaemon, loadSetting, onDaemonChange, storeSetting } from "./daemon";
import * as events from "./events";
import { loadToken, storeToken } from "./secret";

export type Phase = "starting" | "needsLogin" | "online" | "offline";

const RANK: Record<Scope, number> = { read: 0, control: 1, admin: 2 };

let phase = $state<Phase>("starting");
let scope = $state<Scope | null>(null);
let info = $state.raw<Schemas["SystemInfo"] | null>(null);
let capabilities = $state.raw<Schemas["SystemCapabilitiesDto"] | null>(null);
let error = $state.raw<ApiProblem | null>(null);

/** Bumped by every check and logout: older answers are dropped. */
let generation = 0;
let checking = false;

/** The stored token with the address it was issued for. */
function saved(): { daemon: string; token: string; paired: boolean } | null {
  try {
    const value = JSON.parse(loadToken() ?? "null") as ReturnType<typeof saved>;
    return value?.daemon === daemonUrl() ? value : null;
  } catch {
    return null;
  }
}

function remember(token: string, daemon: string, paired: boolean): void {
  storeToken(JSON.stringify({ daemon, token, paired }));
}

setToken(saved()?.token ?? null);

/** Drop the current daemon's token; another daemon's stays stored. */
function forget(): void {
  setToken(null);
  if (saved()) storeToken(null);
}

function signedOut(problem: ApiProblem | null): void {
  events.disconnect();
  scope = null;
  info = null;
  capabilities = null;
  error = problem;
  phase = "needsLogin";
}

/** How long the first answer may take. A computer that is switched off never refuses. */
const REACH_MS = 10_000;

const NAME_KEY = "ferrosky.daemonName";

/** What the current daemon was called when it last answered. */
function lastName(): string | null {
  try {
    const value = JSON.parse(loadSetting(NAME_KEY) ?? "null") as { daemon: string; name: string } | null;
    return value?.daemon === daemonUrl() ? value.name : null;
  } catch {
    return null;
  }
}

async function systemInfo(): Promise<Schemas["SystemInfo"]> {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), REACH_MS);
  try {
    return await unwrap(api.GET("/system/info", { signal: controller.signal }));
  } catch (e) {
    throw controller.signal.aborted ? new ApiProblem(0, { reason: "request-timeout" }) : e;
  } finally {
    clearTimeout(timer);
  }
}

/** Ask the daemon who we are. `retry` drops a rejected token and tries without one. */
async function check(retry = true): Promise<void> {
  if (!hasDaemon()) return;
  const mine = ++generation;
  checking = true;
  try {
    const nextInfo = await systemInfo();
    const nextCapabilities = await unwrap(api.GET("/system/capabilities"));
    const principal = await unwrap(api.GET("/system/principal"));
    if (!principal || typeof principal.scope !== "string" || !Object.hasOwn(RANK, principal.scope)) {
      if (mine === generation) scope = null;
      throw new ApiProblem(0, { reason: "bad-response" });
    }
    const nextScope = principal.scope;
    if (mine !== generation) return;
    info = nextInfo;
    const name = nextInfo.hostname ?? nextInfo.instance?.name;
    if (name) storeSetting(NAME_KEY, JSON.stringify({ daemon: daemonUrl(), name }));
    capabilities = nextCapabilities;
    scope = nextScope;
    error = null;
    phase = "online";
    events.connect();
  } catch (e) {
    if (mine !== generation) return;
    const problem = e instanceof ApiProblem ? e : new ApiProblem(0, { reason: "network" });
    if (problem.status === 401) {
      // A trusted loopback daemon needs no token, so try once more without the rejected one.
      if (getToken() !== null && retry) {
        forget();
        events.disconnect();
        return await check(false);
      }
      signedOut(problem);
    } else {
      error = problem;
      phase = "offline";
      // The socket's backoff is the only retry; a refused address is not retried.
      if (problem.status !== 403) events.connect();
    }
  } finally {
    if (mine === generation) checking = false;
  }
}

async function loginWithToken(value: string): Promise<void> {
  const daemon = daemonUrl();
  const token = value.trim();
  events.disconnect();
  setToken(token, daemon);
  await check(false);
  if (phase === "online") {
    remember(token, daemon, false);
    return;
  }
  const problem = error ?? new ApiProblem(0, { reason: "network" });
  // Unreachable is not rejected: keep it for the retry.
  if (problem.status === 0 || problem.status >= 500) remember(token, daemon, false);
  else forget();
  throw problem;
}

/** Set the password in the first-time setup, or sign in with it. The daemon answers with a token of
 * this device; the password is not kept. */
async function enter(how: "setup" | "login", password: string, clientName: string): Promise<void> {
  const daemon = daemonUrl();
  const body = { password, clientName };
  const client = await unwrap(
    how === "setup" ? api.POST("/system/access/setup", { body }) : api.POST("/system/access/login", { body }),
  );
  events.disconnect();
  setToken(client.token, daemon);
  remember(client.token, daemon, true);
  await check(false);
}

/** Sign out. Returns `false` when a paired token could not be revoked on the daemon. */
async function logout(): Promise<boolean> {
  generation += 1;
  checking = true;
  let revoked = true;
  if (saved()?.paired) {
    try {
      await unwrap(api.DELETE("/system/pairing/token"));
    } catch (e) {
      // 401: the daemon no longer knows the token anyway.
      revoked = e instanceof ApiProblem && e.status === 401;
    }
  }
  forget();
  checking = false;
  signedOut(null);
  return revoked;
}

onDaemonChange(() => {
  generation += 1;
  checking = false;
  signedOut(null);
  phase = "starting";
  setToken(saved()?.token ?? null);
  void check();
});
onUnauthorized(() => {
  if (!checking && phase !== "needsLogin") void check();
});
events.onConnection((connected) => {
  if (phase === "needsLogin") return;
  if (connected) {
    if (phase !== "online" && !checking) void check();
  } else {
    if (phase === "online") phase = "offline";
    // Tells a rejected token (the browser hides the upgrade status) from a lost daemon.
    if (!checking) void check();
  }
});

/** The connection to the daemon and what this client may do. */
export const session = {
  get phase(): Phase {
    return phase;
  },
  get scope(): Scope | null {
    return scope;
  },
  get info(): Schemas["SystemInfo"] | null {
    return info;
  },
  /** The name of the daemon from its last answer, also while it is not reachable. */
  get lastName(): string | null {
    return lastName();
  },
  get capabilities(): Schemas["SystemCapabilitiesDto"] | null {
    return capabilities;
  },
  /** Why the phase is `offline` or `needsLogin`. */
  get error(): ApiProblem | null {
    return error;
  },
  /** True when the token travels over plain HTTP to another machine. */
  get insecure(): boolean {
    const url = new URL(apiBase());
    return url.protocol === "http:" && !["localhost", "127.0.0.1", "[::1]"].includes(url.hostname);
  },
  can(needed: Scope): boolean {
    return scope !== null && RANK[scope] >= RANK[needed];
  },
  loginWithToken,
  enter,
  logout,
  /** Check again now (a "retry" button). */
  refresh: (): Promise<void> => check(),
};

// Started on first import; tests call `refresh` themselves.
if (import.meta.env.MODE !== "test") queueMicrotask(() => void check());
