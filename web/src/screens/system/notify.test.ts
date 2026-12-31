// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
import { describe, expect, it } from "vitest";
import { fieldOf, lacks, mistakes, settingsOf } from "./notify";

const mail = { server: " smtp.example.org ", username: "me@example.org", password: "secret", to: "a@example.org, b@example.org;" };

describe("an email channel", () => {
  it("sends the port as a number and the recipients as a list", () => {
    expect(settingsOf("email", { ...mail, port: "587", security: "startTls" })).toEqual({
      kind: "email",
      server: "smtp.example.org",
      security: "startTls",
      port: 587,
      username: "me@example.org",
      password: "secret",
      to: ["a@example.org", "b@example.org"],
    });
    // Empty fields are left to the daemon.
    expect(settingsOf("email", { ...mail, port: " " })).toMatchObject({ security: "tls" });
    expect(settingsOf("email", { ...mail, port: " " })).not.toHaveProperty("port");
  });

  it("needs a server, a recipient and somebody who sends", () => {
    expect(lacks("email", mail)).toBe(false);
    expect(lacks("email", { ...mail, to: "" })).toBe(true);
    expect(lacks("email", { ...mail, server: "" })).toBe(true);
    expect(lacks("email", { ...mail, username: "" })).toBe(true);
    expect(lacks("email", { ...mail, username: "", from: "me@example.org" })).toBe(false);
  });

  it("names the field of a mistake", () => {
    expect(mistakes("email", mail)).toEqual({});
    expect(mistakes("email", { ...mail, username: "me" })).toEqual({ from: "fromNeeded" });
    expect(mistakes("email", { ...mail, username: "me", from: "me@example.org" })).toEqual({});
    expect(mistakes("email", { ...mail, from: "me" })).toEqual({ from: "addressInvalid" });
    expect(mistakes("email", { ...mail, to: "a@example.org, b" })).toEqual({ to: "addressInvalid" });
    expect(mistakes("email", { ...mail, to: Array(11).fill("a@example.org").join() })).toEqual({ to: "tooMany" });
    for (const port of ["0", "65536", "1.5", "x"]) expect(mistakes("email", { ...mail, port })).toEqual({ port: "portInvalid" });
    expect(mistakes("ntfy", { topic: "x", port: "x" })).toEqual({});
  });

  it("finds the field of a refused value", () => {
    expect(fieldOf("email", "/settings/to/1")).toBe("to");
    expect(fieldOf("email", "/name")).toBe("name");
    expect(fieldOf("ntfy", "/settings/other")).toBeUndefined();
  });
});
