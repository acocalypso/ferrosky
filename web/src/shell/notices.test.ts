// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { afterEach, expect, it } from "vitest";
import { storeSetting } from "$core/daemon";
import { closeInsecure, insecureSeen } from "./notices";

const KEY = "ferrosky.insecure-seen";
const HOME = "http://192.168.1.20:7420";

afterEach(() => storeSetting(KEY, null));

it("stays closed for the one server it was closed for", () => {
  expect(insecureSeen(HOME)).toBe(false);
  closeInsecure(HOME);
  expect(insecureSeen(HOME)).toBe(true);
  // What a reload finds.
  expect(JSON.parse(localStorage.getItem(KEY) ?? "")).toEqual([HOME]);
  expect(insecureSeen("http://192.168.1.21:7420")).toBe(false);
});

it("keeps the latest addresses and survives a damaged entry", () => {
  storeSetting(KEY, "{broken");
  expect(insecureSeen(HOME)).toBe(false);
  for (let i = 0; i < 25; i += 1) closeInsecure(`http://10.0.0.${i}:7420`);
  closeInsecure("http://10.0.0.24:7420");
  expect(JSON.parse(localStorage.getItem(KEY) ?? "")).toHaveLength(20);
  expect(insecureSeen("http://10.0.0.24:7420")).toBe(true);
  expect(insecureSeen("http://10.0.0.0:7420")).toBe(false);
});
