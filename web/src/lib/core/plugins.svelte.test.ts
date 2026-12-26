// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { cleanup, fireEvent, render, screen } from "@testing-library/svelte";
import { afterEach, describe, expect, it, vi } from "vitest";
import PluginItem from "../../screens/plugins/PluginItem.svelte";
import { chartData, extendLine, formFields, parsePanels, pointer, safeRoute, setAt, withDefaults } from "./panels";
import { PanelView, reloadPanels, resetPanels, usePanels } from "./plugins.svelte";
import { fakeFetch, json, problem } from "./testing";
import { session } from "./session.svelte";

const panels = (items: unknown[]) => parsePanels([{ id: "main", title: "T", placement: "toolsPage", items }]);
const view = (items: unknown[]) => new PanelView("stars", "Star counter", panels(items)[0]!);
const settle = () => new Promise((resolve) => setTimeout(resolve, 20));

afterEach(() => {
  cleanup();
  resetPanels();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe("the form of a plugin", () => {
  it("shows the fields in the order of the author, the others behind them", () => {
    const text = { type: "string" };
    const inner = { type: "object", properties: { x: text, y: text }, "x-ferrosky-order": ["y", "x"] };
    const schema = { properties: { a: text, b: text, c: text, d: inner }, "x-ferrosky-order": ["c", "d", "a"] };
    expect(formFields(schema).map((field) => field.path.join("."))).toEqual(["c", "d.y", "d.x", "a", "b"]);
  });
});

describe("panel data", () => {
  it("keeps routes below the plugin", () => {
    for (const bad of ["stars", "/", "/a//b", "/../x", "/a/./b", "/a\\b", "/%2e%2e/x", "/a b", "//h/x", "/a#b"]) {
      expect(safeRoute(bad), bad).toBe(false);
    }
    expect(safeRoute("/map.png?size=300")).toBe(true);
    expect(panels([{ type: "button", label: "Go", route: "/../../system" }])).toEqual([]);
  });

  it("reads pointers, defaults and nested fields", () => {
    expect(pointer({ "a/b": [{ c: 1 }] }, "/a~1b/0/c")).toBe(1);
    expect(pointer({ a: [1] }, "/a/x")).toBeUndefined();
    expect(withDefaults({ properties: { a: { properties: { b: { default: 2 } } } } }, {})).toEqual({ a: { b: 2 } });
    expect(setAt({ a: { b: 1 }, c: 2 }, ["a", "b"], undefined)).toEqual({ c: 2 });
  });

  it("adds numbers to a line and replaces it with a list", () => {
    let line = extendLine([], 1, 10, 3);
    for (const [at, value] of [[11, 2], [12, 3], [13, 4]] as const) line = extendLine(line, value, at, 3);
    expect(line).toEqual([[11, 2], [12, 3], [13, 4]]);
    expect(extendLine(line, [7, 8], 14, 3)).toEqual([[0, 7], [1, 8]]);
    expect(extendLine(line, [[5, 1], [6, 2]], 14, 3)).toEqual([[5, 1], [6, 2]]);
    expect(extendLine(line, "x", 14, 3)).toBe(line);
    expect(chartData([[[2, 1], [0, 3]], [[1, 5]]])).toEqual({ x: [0, 1, 2], values: [[3, null, 1], [null, 5, null]] });
  });
});

describe("a panel", () => {
  const items = [
    { type: "value", label: "Count", source: { route: "/state", pointer: "/count", everyS: 60 } },
    { type: "chart", title: "Error", points: 3, series: [{ label: "E", source: { route: "/state", pointer: "/count" } }] },
    { type: "chart", title: "Trend", series: [{ label: "T", source: { event: "seen", pointer: "/trend" } }] },
    { type: "button", label: "Reset", route: "/reset" },
  ];

  it("shares one request per route and reads again after a call", async () => {
    let count = 0;
    const calls = fakeFetch(({ method }) => (method === "GET" ? json({ count: ++count }) : json({})));
    const panel = view(items);
    panel.tick();
    panel.tick();
    await settle();
    expect(calls.map((c) => c.path)).toEqual(["/plugins/stars/api/state"]);
    panel.tick();
    expect(calls).toHaveLength(1);
    await panel.call(3, "POST", "/reset", null);
    expect(panel.items[3]!.answer).toEqual({ ok: true, value: null });
    expect(calls[1]).toMatchObject({ method: "POST", path: "/plugins/stars/api/reset", body: null });
    panel.tick();
    await settle();
    expect(calls).toHaveLength(3);
    expect(panel.items[1]!.lines[0]!.map((p) => p[1])).toEqual([1, 2]);
    panel.event("seen", { trend: [4, 5] });
    expect(panel.items[2]!.lines[0]).toEqual([[0, 4], [1, 5]]);
  });

  it("shows the error of a route at its item", async () => {
    fakeFetch(() => problem(502, { detail: "The ring is stuck." }));
    const panel = view(items);
    panel.tick();
    await settle();
    render(PluginItem, { view: panel, item: panel.panel.items[0]!, index: 0, state: panel.items[0]!, level: 3 });
    expect(screen.getByText("The ring is stuck.")).toBeTruthy();
  });

  it("names the plugin for an unknown item and never reads markup", () => {
    const panel = view([{ type: "hologram" }, { type: "text", text: "<b>bold</b>" }]);
    for (const [index, item] of panel.panel.items.entries()) {
      render(PluginItem, { view: panel, item, index, state: panel.items[index]!, level: 3 });
    }
    expect(screen.getByText(/Star counter shows something here.*\(hologram\)/)).toBeTruthy();
    expect(screen.getByText("<b>bold</b>")).toBeTruthy();
  });

  it("sends every field of a form, defaults included", async () => {
    vi.spyOn(session, "can").mockReturnValue(true);
    vi.spyOn(session, "phase", "get").mockReturnValue("online");
    const calls = fakeFetch(() => json({}));
    const panel = view([
      {
        type: "form",
        route: "/target",
        method: "PUT",
        submit: "Apply",
        schema: {
          type: "object",
          properties: {
            angle: { type: "number", title: "Target angle", default: 12.5 },
            fast: { type: "boolean", default: true },
            name: { type: "string" },
            limits: { type: "object", properties: { max: { type: "integer", default: 3 } } },
          },
        },
      },
    ]);
    render(PluginItem, { view: panel, item: panel.panel.items[0]!, index: 0, state: panel.items[0]!, level: 3 });
    await fireEvent.click(screen.getByRole("button", { name: "Apply" }));
    await settle();
    expect(calls[0]).toMatchObject({
      method: "PUT",
      path: "/plugins/stars/api/target",
      body: { angle: 12.5, fast: true, limits: { max: 3 } },
    });
  });
});

describe("the list of panels", () => {
  it("keeps the state of unchanged panels over a reload", async () => {
    let title = "B";
    const calls = fakeFetch(({ path }) => {
      const ids = ["one", "two"];
      if (path === "/plugins") {
        return json({ items: ids.map((id) => ({ id, name: id, registered: { panels: ["main"] } })) });
      }
      const id = path.split("/")[2];
      return json({
        id,
        panels: [{ id: "main", title: id === "one" ? "A" : title, placement: "toolsPage", items: [{ type: "text", text: "x" }] }],
      });
    });
    let list!: ReturnType<typeof usePanels>;
    const stop = $effect.root(() => {
      list = usePanels("toolsPage");
    });
    await reloadPanels();
    await settle();
    const [first, second] = list.list;
    expect(list.list).toHaveLength(2);
    first!.items[0]!.pending = true;
    title = "C";
    await reloadPanels();
    await settle();
    expect(list.list[0]).toBe(first);
    expect(list.list[1]).not.toBe(second);
    expect(calls.length).toBeGreaterThanOrEqual(6);
    stop();
  });
});
