// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ApiProblem, api, image, onUnauthorized, setToken, unwrap } from "./api";
import { apiBase, daemonUrl, setDaemonUrl } from "./daemon";
import { fakeFetch, flush, json, problem } from "./testing";

const caught = (p: Promise<unknown>) => p.then(() => null, (e: unknown) => e as ApiProblem);

beforeEach(() => vi.useFakeTimers());
afterEach(() => {
  setDaemonUrl(null);
  setToken(null);
  onUnauthorized(() => {});
  localStorage.clear();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe("api", () => {
  it("sends the token only when one is set, never in the URL", async () => {
    const calls = fakeFetch(() => json({ status: "ok" }));
    await unwrap(api.GET("/system/health"));
    setToken("secret");
    await unwrap(api.GET("/system/health"));
    expect(calls.map((c) => c.authorization)).toEqual([null, "Bearer secret"]);
    expect(calls[1]?.url).toBe(`${location.origin}/api/v1/system/health`);
  });

  it("parses problems, non-JSON bodies and network failures", async () => {
    fakeFetch(() => problem(403, { reason: "auth-scope-required", reasonArgs: { scope: "control" }, requiredScope: "control", detail: "d" }));
    expect(await caught(unwrap(api.GET("/system/info")))).toMatchObject({
      status: 403, reason: "auth-scope-required", args: { scope: "control" }, requiredScope: "control", detail: "d",
    });
    fakeFetch(() => new Response("<html>Bad gateway</html>", { status: 502 }));
    const gateway = await caught(unwrap(api.GET("/system/info")));
    expect(gateway).toBeInstanceOf(ApiProblem);
    expect(gateway?.status).toBe(502);
    fakeFetch(() => new Response("<html>", { status: 200 }));
    expect(await caught(unwrap(api.GET("/system/info")))).toMatchObject({ status: 0, reason: "bad-response" });
    fakeFetch(() => Promise.reject(new TypeError("offline")));
    expect(await caught(unwrap(api.GET("/system/info")))).toMatchObject({ status: 0, reason: "network" });
  });

  it("times out and honours an AbortSignal", async () => {
    fakeFetch(() => new Promise<Response>(() => {}));
    const slow = caught(unwrap(api.GET("/system/info")));
    await vi.advanceTimersByTimeAsync(30_000);
    expect(await slow).toMatchObject({ status: 0, reason: "request-timeout" });

    const controller = new AbortController();
    const aborted = caught(unwrap(api.GET("/system/info", { signal: controller.signal })));
    await flush();
    controller.abort();
    expect((await aborted)?.name).toBe("AbortError");
  });

  it("reports a 401 only for the token in use", async () => {
    const handler = vi.fn();
    onUnauthorized(handler);
    let answer!: (r: Response) => void;
    fakeFetch(() => new Promise<Response>((r) => (answer = r)));
    setToken("old");
    const stale = caught(unwrap(api.GET("/system/info")));
    await flush();
    setToken("new");
    answer(problem(401));
    await stale;
    expect(handler).not.toHaveBeenCalled();
    fakeFetch(() => problem(401));
    await caught(unwrap(api.GET("/system/info")));
    expect(handler).toHaveBeenCalledOnce();
  });

  it("fetches images with the header", async () => {
    setToken("secret");
    const calls = fakeFetch(() => new Response(new Uint8Array([1, 2, 3]), { headers: { "Content-Type": "image/jpeg" } }));
    const blob = await image("/images/1/preview?width=64");
    expect(blob.size).toBe(3);
    expect(blob.type).toBe("image/jpeg");
    expect(calls[0]?.authorization).toBe("Bearer secret");
    expect(calls[0]?.url).not.toContain("secret");
  });
});

describe("daemon address", () => {
  it("defaults to the page origin and drives REST and images", async () => {
    expect(daemonUrl()).toBe(location.origin);
    setDaemonUrl("https://scope.local:7420/api/v1/");
    expect(daemonUrl()).toBe("https://scope.local:7420");
    const calls = fakeFetch(() => json({}));
    await unwrap(api.GET("/system/health"));
    await image("/api/v1/images/1/thumbnail");
    expect(calls.map((c) => c.url)).toEqual([
      "https://scope.local:7420/api/v1/system/health",
      "https://scope.local:7420/api/v1/images/1/thumbnail",
    ]);
    expect(() => setDaemonUrl("ftp://x")).toThrow(TypeError);
    setDaemonUrl(null);
    expect(apiBase()).toBe(`${location.origin}/api/v1`);
  });

  it("never sends a token to another address", async () => {
    const calls = fakeFetch(() => json({}));
    setToken("secret");
    setDaemonUrl("http://other:7420");
    await unwrap(api.GET("/system/health"));
    setDaemonUrl(null);
    await unwrap(api.GET("/system/health"));
    expect(calls.map((c) => c.authorization)).toEqual([null, "Bearer secret"]);
  });
});
