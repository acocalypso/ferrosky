// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
import { describe, expect, it } from "vitest";
import { parseAddress } from "./daemon";

describe("parseAddress", () => {
  it.each([
    ["192.168.1.20", "http://192.168.1.20:7420"],
    [" pi.local ", "http://pi.local:7420"],
    ["pi.local:8000", "http://pi.local:8000"],
    ["pi.local:80", "http://pi.local"],
    ["[fd12::1]", "http://[fd12::1]:7420"],
    ["https://sky.example.org", "https://sky.example.org"],
    ["http://pi.local:7420/api/v1/", "http://pi.local:7420"],
  ])("reads %s", (input, url) => {
    expect(parseAddress(input)).toEqual({ url, pair: null });
  });

  it("takes the pairing link apart", () => {
    expect(parseAddress("http://pi.local:7420/#pair=FSKPAIR1%3AAB-CD%3A01")).toEqual({
      url: "http://pi.local:7420",
      pair: "FSKPAIR1:AB-CD:01",
    });
  });

  it.each(["", "  ", "two words", "ftp://pi.local", "http://"])("refuses %j", (input) => {
    expect(() => parseAddress(input)).toThrow(TypeError);
  });
});
