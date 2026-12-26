// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { describe, expect, it } from "vitest";
import { navigate, route } from "./router.svelte";

describe("router", () => {
  it("parses parameters and the query", () => {
    navigate("/targets/M%2031?tab=chart");
    expect(route.path).toBe("/targets/M 31");
    expect(route.match("/targets/:id")).toEqual({ id: "M 31" });
    expect(route.match("/targets")).toBeNull();
    expect(route.match("/capture/:id")).toBeNull();
    expect(route.query.get("tab")).toBe("chart");
  });

  it("replaces the entry and ignores non-route hashes", () => {
    const length = history.length;
    navigate("capture", { replace: true });
    expect(route.segments).toEqual(["capture"]);
    expect(history.length).toBe(length);
    location.hash = "#pair=abc";
    window.dispatchEvent(new HashChangeEvent("hashchange"));
    expect(route.path).toBe("/");
    expect(location.hash).toBe("#pair=abc");
  });
});
