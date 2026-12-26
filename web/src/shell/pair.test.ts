// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { describe, expect, it, vi } from "vitest";

// One module instance for both tests, in order: its listener stays on the window.

describe("pairing link", () => {
  it("leaves the address and the history on import and is handed out once", async () => {
    history.replaceState(null, "", "/index.html?x=1#pair=FSKPAIR1%3ACODE%3AID");
    const entries = history.length;
    const fetch = vi.fn();
    vi.stubGlobal("fetch", fetch);
    const { takePairLink } = await import("./pair");
    expect(location.href).not.toContain("pair");
    expect(location.search).toBe("?x=1");
    expect(history.length).toBe(entries);
    expect(fetch).not.toHaveBeenCalled();
    expect(takePairLink()).toBe("FSKPAIR1:CODE:ID");
    expect(takePairLink()).toBeNull();
    vi.unstubAllGlobals();
  });

  it("catches a link pasted into an open page", async () => {
    history.replaceState(null, "", "/");
    const { onPairLink, takePairLink } = await import("./pair");
    expect(takePairLink()).toBeNull();
    const seen = vi.fn();
    onPairLink(seen);
    history.replaceState(null, "", "#pair=FSKPAIR1:A:B");
    globalThis.dispatchEvent(new HashChangeEvent("hashchange"));
    expect(seen).toHaveBeenCalled();
    expect(location.hash).toBe("");
    expect(takePairLink()).toBe("FSKPAIR1:A:B");
  });
});
