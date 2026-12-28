// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { api, unwrap, type Scope } from "./api";
import { daemonUrl, setDaemonUrl } from "./daemon";
import { disconnect } from "./events";
import { session } from "./session.svelte";
import { FakeSocket, fakeFetch, fakeSocket, flush, json, problem, type Call } from "./testing";

const stored = () => JSON.parse(localStorage.getItem("ferrosky.token") ?? "null") as unknown;

/** A daemon that knows the tokens in `tokens`; without one it trusts loopback when told to. */
function daemon(tokens: Record<string, Scope>, loopback = false, revoke = 204) {
  return (call: Call): Response => {
    if (call.path === "/system/access/login" || call.path === "/system/access/setup") {
      return json({ token: "paired", tokenName: "pair-1", scope: "control" });
    }
    if (call.path === "/system/health") return json({ status: "ok", instanceId: "me" });
    const token = call.authorization?.slice("Bearer ".length);
    const scope = token ? tokens[token] : loopback ? "admin" : undefined;
    if (!scope) return problem(401, { reason: "auth-token-invalid" });
    if (call.path === "/system/pairing/token") return revoke === 204 ? new Response(null, { status: 204 }) : problem(revoke);
    if (call.path === "/system/principal") return json({ scope, kind: token ? "token" : "loopback", name: "test" });
    return json({ version: "1" });
  };
}

beforeEach(() => {
  vi.useFakeTimers();
  vi.spyOn(Math, "random").mockReturnValue(1);
  fakeSocket();
});
afterEach(async () => {
  fakeFetch(daemon({}));
  await session.logout();
  setDaemonUrl(null);
  await flush();
  await session.logout();
  disconnect();
  localStorage.clear();
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe("session", () => {
  it("is online without a token on a trusting loopback daemon", async () => {
    fakeFetch(daemon({}, true));
    await session.refresh();
    expect(session.phase).toBe("online");
    expect(session.scope).toBe("admin");
    expect(session.info).not.toBeNull();
    expect(FakeSocket.all).toHaveLength(1);
  });

  it("gives up on a silent daemon after ten seconds, still knows its name, and connects later", async () => {
    fakeFetch((call) =>
      call.path === "/system/info" ? json({ hostname: "observatory", instance: { name: "default" } }) : daemon({}, true)(call),
    );
    await session.refresh();
    let answers = false;
    fakeFetch((call) => (answers ? daemon({}, true)(call) : new Promise<Response>(() => {})));
    const check = session.refresh();
    await vi.advanceTimersByTimeAsync(9_900);
    expect(session.phase).toBe("online");
    await vi.advanceTimersByTimeAsync(200);
    await check;
    expect(session.phase).toBe("offline");
    expect(session.error?.reason).toBe("request-timeout");
    expect(session.lastName).toBe("observatory");
    answers = true;
    await session.refresh();
    expect(session.phase).toBe("online");
  });

  it("drops previous privileges when the principal response is malformed", async () => {
    fakeFetch(daemon({}, true));
    await session.refresh();
    expect(session.can("admin")).toBe(true);
    fakeFetch(() => json({}));
    await session.refresh();
    expect(session.phase).toBe("offline");
    expect(session.scope).toBeNull();
    expect(session.can("control")).toBe(false);
  });

  it.each<Scope>(["read", "control", "admin"])("detects the %s scope", async (scope) => {
    const calls = fakeFetch(daemon({ t: scope }));
    await session.loginWithToken("t");
    expect(calls.map((call) => call.path)).toContain("/system/principal");
    expect(calls.some((call) => call.path === "/system/tokens" || call.method === "DELETE")).toBe(false);
    expect(session.scope).toBe(scope);
    expect(session.can("read")).toBe(true);
    expect(session.can("control")).toBe(scope !== "read");
    expect(session.can("admin")).toBe(scope === "admin");
    expect(stored()).toEqual({ daemon: daemonUrl(), token: "t", paired: false });
  });

  it("rejects a wrong token and clears a stored one that stops working", async () => {
    fakeFetch(daemon({}, true));
    await expect(session.loginWithToken("bad")).rejects.toMatchObject({ status: 401 });
    expect(session.phase).toBe("needsLogin");
    expect(stored()).toBeNull();

    const tokens: Record<string, Scope> = { t: "control" };
    fakeFetch(daemon(tokens));
    await session.loginWithToken("t");
    delete tokens.t;
    await unwrap(api.GET("/system/info")).catch(() => {});
    await flush();
    expect(session.phase).toBe("needsLogin");
    expect(session.can("read")).toBe(false);
    expect(stored()).toBeNull();
  });

  it("keeps working when storage throws", async () => {
    vi.spyOn(Storage.prototype, "getItem").mockImplementation(() => { throw new Error("denied"); });
    vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => { throw new Error("denied"); });
    vi.spyOn(Storage.prototype, "removeItem").mockImplementation(() => { throw new Error("denied"); });
    const calls = fakeFetch(daemon({ t: "read" }));
    await session.loginWithToken("t");
    await session.refresh();
    expect(session.phase).toBe("online");
    expect(calls.at(-1)?.authorization).toBe("Bearer t");
  });

  it("sets the password or signs in with it and revokes on logout, also clearing when that fails", async () => {
    for (const [how, status, expected] of [["setup", 204, true], ["login", 500, false]] as const) {
      const calls = fakeFetch(daemon({ paired: "control" }, false, status));
      await session.enter(how, " stern klar ", "Phone");
      expect(calls[0]).toMatchObject({
        path: `/system/access/${how}`,
        authorization: null,
        body: { password: " stern klar ", clientName: "Phone" },
      });
      expect(session.phase).toBe("online");
      expect(stored()).not.toContain("stern");
      expect(await session.logout()).toBe(expected);
      expect(calls.some((c) => c.method === "DELETE" && c.path === "/system/pairing/token")).toBe(true);
      expect(session.phase).toBe("needsLogin");
      expect(stored()).toBeNull();
    }
  });

  it("goes offline, keeps the token and returns through the socket", async () => {
    fakeFetch(daemon({ t: "control" }));
    await session.loginWithToken("t");
    FakeSocket.last.hello();
    fakeFetch(() => Promise.reject(new TypeError("down")));
    FakeSocket.last.drop();
    await flush();
    expect(session.phase).toBe("offline");
    expect(stored()).not.toBeNull();
    fakeFetch(daemon({ t: "control" }));
    await vi.advanceTimersByTimeAsync(500);
    FakeSocket.last.hello();
    await flush();
    expect(session.phase).toBe("online");
  });

  it("does not let an older check overwrite logout", async () => {
    let release!: () => void;
    const gate = new Promise<void>((r) => (release = r));
    const answer = daemon({}, true);
    fakeFetch(async (call) => {
      await gate;
      return answer(call);
    });
    const checking = session.refresh();
    await flush();
    await session.logout();
    release();
    await checking;
    expect(session.phase).toBe("needsLogin");
  });

  it("keeps a token with the daemon that issued it", async () => {
    const calls = fakeFetch(daemon({ t: "control" }));
    await session.loginWithToken("t");
    calls.length = 0;
    setDaemonUrl("http://other:7420");
    await flush();
    expect(calls.length).toBeGreaterThan(0);
    expect(calls.every((c) => c.authorization === null && c.url.startsWith("http://other:7420/"))).toBe(true);
    expect(session.phase).toBe("needsLogin");
    expect(FakeSocket.all.every((s) => !s.url.includes("other") || !s.url.includes("access_token"))).toBe(true);
    setDaemonUrl(null);
    await flush();
    expect(session.phase).toBe("online");
    expect(calls.at(-1)?.authorization).toBe("Bearer t");
  });
});
