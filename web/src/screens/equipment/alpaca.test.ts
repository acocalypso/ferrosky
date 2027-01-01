// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { expect, it } from "vitest";
import { alpacaAddress } from "./alpaca";

// The same cases as in alpaca_hosts.rs of the desktop app.
it.each([
  ["192.168.1.20:11111", "mount", "", "192.168.1.20:11111"],
  [" 192.168.1.20:11111/ ", "mount", "1", "192.168.1.20:11111/api/v1/telescope/1"],
  ["192.168.1.20:11111", "mount", "0", "192.168.1.20:11111/api/v1/telescope/0"],
  ["192.168.1.20:11111", "guideCamera", " 2 ", "192.168.1.20:11111/api/v1/camera/2"],
  ["192.168.1.20:11111", "guider", "1", "192.168.1.20:11111"],
  ["192.168.1.20:11111", "mount", "99999999999", null],
  ["192.168.1.20:11111", "mount", "-1", null],
  ["192.168.1.20:11111", "mount", "one", null],
  ["  ", "mount", "1", null],
] as const)("%s, %s, number %s", (server, kind, number, stored) => {
  expect(alpacaAddress(server, kind, number)).toBe(stored);
});
