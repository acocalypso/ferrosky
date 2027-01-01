// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { readFileSync, readdirSync } from "node:fs";
import { expect, it } from "vitest";
import de from "../locales/de/shell.json";
import en from "../locales/en/shell.json";
import { areaOf, areaOfJob } from "./routes";

it("leads a running job to the screen that shows it", () => {
  expect(areaOfJob("polar.alignment")).toBe("polar");
  expect(areaOfJob("autofocus.run")).toBe("focus");
  expect(areaOfJob("mount.slew")).toBe("equipment");
  expect(areaOfJob("backup.create")).toBe("system");
});

it("knows the page of a plugin but no other unknown area", () => {
  expect(areaOf("plugin")).toBe("plugin");
  expect(areaOf("plugins")).toBeNull();
  expect(areaOf(undefined)).toBe("home");
});

it("has a name for every job kind that the daemon declares", () => {
  const source = "../crates/app/src";
  const kinds = readdirSync(source, { recursive: true, encoding: "utf8" })
    .filter((file) => file.endsWith(".rs"))
    .flatMap((file) => [...readFileSync(`${source}/${file}`, "utf8").matchAll(/_KIND: &str = "([^"]+\.[^"]+)"/g)])
    .map((match) => `shell.job.${match[1]}`);
  expect(kinds).toContain("shell.job.polarAdjuster.move");
  for (const names of [de, en]) expect(kinds.filter((kind) => !(kind in names))).toEqual([]);
});
