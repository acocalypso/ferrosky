// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
import { describe, expect, it } from "vitest";
import {
  applyEvent,
  indexTree,
  moveIndex,
  nextStep,
  parseDec,
  parseIssue,
  parseRa,
  progress,
  running,
  visible,
  type Node,
  type NodeState,
  type ServerEvent,
} from "./model";

const node = (id: string, kind: string, extra: Partial<Node> = {}): Node => ({ id, kind, ...extra });
const root = node("root", "container.root", {
  items: [
    node("target", "container.deepSkyObject", {
      params: { name: "M 42" },
      triggers: [node("dither", "trigger.ditherAfterExposures")],
      items: [
        node("slew", "mount.slew"),
        node("lights", "imaging.takeManyExposures", { params: { exposureS: 60, count: 10 } }),
        node("off", "mount.park", { enabled: false }),
        node("plugin", "plugin.x.wave"),
      ],
    }),
  ],
});
const tree = indexTree(root);

let seq = 0;
const event = (topic: string, data: Record<string, unknown>): ServerEvent => ({
  seq: ++seq,
  at: "2026-12-22T00:00:00Z",
  topic,
  data,
});
const changed = (id: string, status: NodeState["status"], detail?: string) =>
  event("sequence.node", { id, state: { status, attempt: 1, ...(detail ? { detail } : {}) } });
const item = (id: string) => tree.byId.get(id)!;

describe("merging events", () => {
  it("shows the deepest running item and counts frames", () => {
    const states = new Map<string, NodeState>();
    for (const e of [
      event("sequence.state", { status: "running" }),
      changed("root", "running"),
      changed("target", "running"),
      changed("slew", "running"),
      changed("slew", "finished"),
      changed("lights", "running", "4/10"),
    ]) {
      expect(applyEvent(states, e, tree)).toBe(false);
    }
    expect(running(tree, states).map((i) => i.id)).toEqual(["lights"]);
    expect(progress(tree, states)).toEqual({
      steps: 3,
      stepsDone: 1,
      frames: 10,
      framesDone: 3,
      remainingS: 420,
    });
    expect(nextStep(tree, states, item("lights"))?.id).toBe("plugin");
    applyEvent(states, changed("dither", "running"), tree);
    expect(running(tree, states).map((i) => i.id)).toEqual(["dither", "lights"]);
  });

  it("keeps an unknown item and asks for the tree", () => {
    const states = new Map<string, NodeState>();
    expect(applyEvent(states, changed("new-visit", "running"), tree)).toBe(true);
    expect(states.get("new-visit")?.status).toBe("running");
    expect(running(tree, states)).toEqual([]);
    expect(applyEvent(states, changed("new-visit", "running"), null)).toBe(false);
  });

  it("starts over for a new run and a load, and keeps the end of a run", () => {
    const states = new Map<string, NodeState>([["slew", { status: "failed", attempt: 1 }]]);
    applyEvent(states, event("sequence.state", { status: "finished" }), tree);
    expect(states.size).toBe(1);
    applyEvent(states, changed("root", "running"), tree);
    expect([...states.keys()]).toEqual(["root"]);
    applyEvent(states, event("sequence.state", { status: "ready" }), tree);
    expect(states.size).toBe(0);
  });

  it("drops the old statuses when a loop starts over", () => {
    const states = new Map<string, NodeState>();
    for (const id of ["slew", "lights", "plugin"]) applyEvent(states, changed(id, "finished"), tree);
    applyEvent(states, changed("slew", "running"), tree);
    expect([...states.keys()]).toEqual(["slew"]);
  });
});

describe("tree", () => {
  it("hides the children of collapsed items", () => {
    expect(visible(tree, new Set(["target"])).map((i) => i.id)).toEqual(["root", "target"]);
    expect(visible(tree, new Set()).map((i) => i.id)).toContain("plugin");
  });

  it("moves instructions only inside their container", () => {
    expect(moveIndex(item("slew"), -1)).toBeNull();
    expect(moveIndex(item("slew"), 1)).toBe(1);
    expect(moveIndex(item("plugin"), 1)).toBeNull();
    expect(moveIndex(item("dither"), 1)).toBeNull();
  });
});

describe("input", () => {
  it("reads coordinates", () => {
    expect(parseRa("05 35 17")).toBeCloseTo(83.8208, 3);
    expect(parseRa("5.588h")).toBeCloseTo(83.82, 2);
    expect(parseRa("24 00 00")).toBeNull();
    expect(parseDec("-05 23 28")).toBeCloseTo(-5.3911, 3);
    expect(parseDec("+41° 16′ 09″")).toBeCloseTo(41.269, 3);
    expect(parseDec("91")).toBeNull();
    expect(parseDec("5 70")).toBeNull();
    expect(parseDec("abc")).toBeNull();
  });

  it("finds the item of a refused start", () => {
    const id = "01920000-0000-7000-8000-000000000001";
    expect(parseIssue(`mount.slew (${id}): no target`)).toEqual({ id, reason: "no target" });
    expect(parseIssue("no site")).toEqual({ id: null, reason: "no site" });
  });
});
