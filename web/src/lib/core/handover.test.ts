// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { afterEach, expect, it, vi } from "vitest";
import { openInstance, takeOver } from "./handover";
import { loadToken, storeToken } from "./secret";

afterEach(() => {
  storeToken(null);
  location.hash = "";
  vi.unstubAllGlobals();
});

it("opens a page of the other instance with the credential in the fragment", () => {
  const assign = vi.fn();
  vi.stubGlobal("location", { origin: "http://pi:7420", hash: "", assign });
  const client = { token: "fsk_abc" } as never;
  openInstance({ port: 7421, client }, "equipment");
  openInstance({ port: 7421 }, "equipment");
  openInstance({ port: 7421, client });
  expect(assign.mock.calls.map(([url]) => url)).toEqual([
    "http://pi:7421/#access=fsk_abc/equipment",
    "http://pi:7421/#/equipment",
    "http://pi:7421/#access=fsk_abc/",
  ]);
});

it("takes the credential out of the address and stays on the page", () => {
  location.hash = "#access=fsk_abc/equipment";
  takeOver();
  expect(location.hash).toBe("#/equipment");
  expect(loadToken()).toContain("fsk_abc");
});

it("refuses anything that is no page and no credential", () => {
  location.hash = "#access=wrong!/..%2Fevil";
  takeOver();
  expect(location.hash).toBe("#/");
  expect(loadToken()).toBeNull();
});
