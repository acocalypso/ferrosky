// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

/* Names this interface shares with the daemon and the desktop app, read from their sources. */

import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import deCore from "../../locales/de/core.json";
import enCore from "../../locales/en/core.json";
import deShell from "../../locales/de/shell.json";
import enShell from "../../locales/en/shell.json";

const root = join(process.cwd(), "..");
const read = (...path: string[]) => readFileSync(join(root, ...path), "utf8");

function sources(directory: string): string[] {
  return readdirSync(directory, { withFileTypes: true }).flatMap((entry) => {
    const path = join(directory, entry.name);
    if (entry.isDirectory()) return sources(path);
    return /\.(svelte|ts)$/.test(entry.name) && !entry.name.includes(".test.") && !entry.name.endsWith(".d.ts") ? [path] : [];
  });
}

describe("names shared with the daemon", () => {
  it("listens only to events the daemon sends", () => {
    const events = new Set([...read("crates/proto/src/event.rs").matchAll(/\bt\(\s*"([^"]+)"/g)].map((m) => m[1] as string));
    expect(events.size).toBeGreaterThan(50);
    const known = (topic: string) =>
      topic.endsWith("*") ? [...events].some((event) => event.startsWith(topic.slice(0, -1))) : events.has(topic);
    const unknown: string[] = [];
    let seen = 0;
    for (const file of sources(join(process.cwd(), "src"))) {
      const text = readFileSync(file, "utf8");
      for (const list of text.matchAll(/(?:topics:\s*|TOPICS[^=\n]*=\s*|subscribe\(\s*)\[([^\]]*)\]/g)) {
        for (const topic of (list[1] as string).matchAll(/"([^"]+)"/g)) {
          seen += 1;
          if (!known(topic[1] as string)) unknown.push(`${file}: ${topic[1]}`);
        }
      }
    }
    expect(seen).toBeGreaterThan(50);
    expect(unknown).toEqual([]);
  });

  it("has a text for every refusal the desktop app knows", () => {
    const ids = [...read("bins/ferrosky-gui/locales/en/errors.ftl").matchAll(/^error-([\w-]+) =/gm)].map((m) => m[1]);
    expect(ids.length).toBeGreaterThan(200);
    for (const texts of [enCore, deCore]) expect(ids.filter((id) => !(`core.error.${id}` in texts))).toEqual([]);
  });

  it("has a name for every job the desktop app knows", () => {
    const list = read("bins/ferrosky-gui/src/shell/jobs_panel.rs").split("const KINDS")[1]?.split("];")[0] ?? "";
    const kinds = [...list.matchAll(/"([\w.-]+)"/g)].map((m) => m[1]);
    expect(kinds.length).toBeGreaterThan(60);
    for (const texts of [enShell, deShell]) expect(kinds.filter((kind) => !(`shell.job.${kind}` in texts))).toEqual([]);
  });
});
