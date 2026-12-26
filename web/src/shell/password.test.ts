// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { describe, expect, it } from "vitest";
import { passwordProblem } from "./password";

describe("a new password", () => {
  it("follows the daemon's rules", () => {
    expect(passwordProblem("sternklar", "sternklar")).toBeNull();
    expect(passwordProblem("sternklar", "sternklat")).toBe("different");
    for (const bad of ["1234567", "🌙🌙🌙🌙🌙", "12345678\t", "x".repeat(257), "ü".repeat(129)]) {
      expect(passwordProblem(bad, bad)).toBe("rules");
    }
  });
});
