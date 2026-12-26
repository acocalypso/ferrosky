// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
import { describe, expect, it } from "vitest";
import { findDaemons, toDaemons } from "./native";

describe("toDaemons", () => {
  it("distinguishes default instances by computer and keeps the bound port", () => {
    const txt = { instance: "default", computer: "Observatory" };
    expect(toDaemons([{ name: "Ferrosky", port: 61381, hosts: ["192.168.1.20"], txt }])).toEqual([
      { name: "Observatory · default", url: "http://192.168.1.20:61381" },
    ]);
  });
  it("builds addresses, prefers IPv4 and follows the TLS flag", () => {
    expect(
      toDaemons([
        { name: "Ferrosky b", port: 7421, hosts: ["fd12::1", "192.168.1.20"], txt: { id: "2", instance: "b", tls: "true" } },
        { name: "Ferrosky a", port: 7420, hosts: ["fd12::1"], txt: { id: "1", instance: "a", tls: "false" } },
      ]),
    ).toEqual([
      { name: "a", url: "http://[fd12::1]:7420" },
      { name: "b", url: "https://192.168.1.20:7421" },
    ]);
  });

  it("lists a daemon once and skips services without a usable address", () => {
    const service = { name: "x", port: 7420, hosts: ["10.0.0.2"], txt: { id: "1" } };
    expect(toDaemons([service, service, { name: "y", port: 7420, hosts: ["fe80::1"] }, { name: "z", port: 0, hosts: ["10.0.0.3"] }])).toEqual([
      { name: "x", url: "http://10.0.0.2:7420" },
    ]);
  });
});

it("finds nothing in a browser", async () => {
  await expect(findDaemons()).resolves.toEqual([]);
});
