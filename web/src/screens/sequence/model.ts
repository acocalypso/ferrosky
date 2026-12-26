// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// The loaded tree, the merge of `sequence.*` events into it, and what is derived from both.

import type { Schemas } from "$core/api";

export type Node = Schemas["Node"];
export type NodeState = Schemas["NodeState"];
export type RunStatus = Schemas["RunStatus"];
export type ServerEvent = Schemas["EventFrame"];
export type ListName = "items" | "conditions" | "triggers";

export interface Item {
  node: Node;
  id: string;
  kind: string;
  depth: number;
  parent: Item | null;
  list: ListName;
  index: number;
  siblings: number;
  /** This item and all containers above it are enabled. */
  active: boolean;
  inTrigger: boolean;
  children: Item[];
}

export interface Tree {
  /** Every item, parents before their children, in the order they are shown. */
  order: Item[];
  byId: Map<string, Item>;
}

export function indexTree(root: Node): Tree {
  const tree: Tree = { order: [], byId: new Map() };
  const add = (node: Node, parent: Item | null, list: ListName, index: number, siblings: number) => {
    const item: Item = {
      node,
      id: node.id ?? "",
      kind: node.kind ?? "",
      depth: parent ? parent.depth + 1 : 0,
      parent,
      list,
      index,
      siblings,
      active: (parent?.active ?? true) && node.enabled !== false,
      inTrigger: list === "triggers" || (parent?.inTrigger ?? false),
      children: [],
    };
    tree.order.push(item);
    tree.byId.set(item.id, item);
    for (const name of ["conditions", "triggers", "items"] as const) {
      const nodes = node[name] ?? [];
      nodes.forEach((child, i) => item.children.push(add(child, item, name, i, nodes.length)));
    }
    return item;
  };
  add(root, null, "items", 0, 1);
  return tree;
}

/** Items below no collapsed item. */
export function visible(tree: Tree, collapsed: ReadonlySet<string>): Item[] {
  const shown: Item[] = [];
  let hiddenBelow = Infinity;
  for (const item of tree.order) {
    if (item.depth > hiddenBelow) continue;
    hiddenBelow = collapsed.has(item.id) && item.children.length > 0 ? item.depth : Infinity;
    shown.push(item);
  }
  return shown;
}

export function ancestors(item: Item): Item[] {
  const list: Item[] = [];
  for (let up = item.parent; up; up = up.parent) list.push(up);
  return list;
}

const settled = (state: NodeState | undefined) =>
  state !== undefined && state.status !== "running";

/**
 * Merge one `sequence.state` or `sequence.node` event into the node states. Returns `true`
 * when the event names an item the tree does not hold, so the tree must be loaded again.
 */
export function applyEvent(
  states: Map<string, NodeState>,
  event: ServerEvent,
  tree: Tree | null,
): boolean {
  if (event.topic === "sequence.state") {
    const { status } = event.data as unknown as Schemas["SequenceRunEvent"];
    // A load, a reset and a new run start with no statuses; an end keeps them.
    if (status === "ready" || status === "running") states.clear();
    return false;
  }
  if (event.topic !== "sequence.node") return false;
  const { id, state } = event.data as unknown as Schemas["SequenceNodeEvent"];
  const item = tree?.byId.get(id);
  if (state.status === "running") {
    // The root starting means a new run.
    if (item && !item.parent) states.clear();
    // A loop or a trigger clears its items without an event when it starts over.
    else if (item?.parent && settled(states.get(id))) {
      for (const sibling of item.parent.children) {
        if (sibling.list === item.list && sibling.index >= item.index) forget(states, sibling);
      }
    }
  }
  states.set(id, state);
  return tree !== null && !item;
}

function forget(states: Map<string, NodeState>, item: Item): void {
  states.delete(item.id);
  item.children.forEach((child) => forget(states, child));
}

/** `3/40` of a running repeated instruction. */
export function repetition(detail: string | null | undefined): { index: number; total: number } | null {
  const match = /^(\d+)\/(\d+)$/.exec(detail ?? "");
  return match ? { index: Number(match[1]), total: Number(match[2]) } : null;
}

/** What runs now: the deepest running items, triggers first. */
export function running(tree: Tree, states: ReadonlyMap<string, NodeState>): Item[] {
  const all = tree.order.filter((item) => states.get(item.id)?.status === "running");
  const above = new Set(all.flatMap((item) => ancestors(item).map((up) => up.id)));
  return all
    .filter((item) => !above.has(item.id))
    .sort((a, b) => Number(b.inTrigger) - Number(a.inTrigger));
}

/** The next enabled instruction after `current` in the list; loops may change the order. */
export function nextStep(
  tree: Tree,
  states: ReadonlyMap<string, NodeState>,
  current: Item,
): Item | null {
  let item = current;
  // A trigger runs before or after an item of its container, so look from the container on.
  while (item.inTrigger && item.parent) item = item.parent;
  const start = tree.order.indexOf(item);
  return (
    tree.order
      .slice(start + 1)
      .find((other) => isStep(other) && !settled(states.get(other.id))) ?? null
  );
}

/** An enabled instruction of the run itself: no container, condition or trigger. */
const isStep = (item: Item) =>
  item.active &&
  !item.inTrigger &&
  item.list === "items" &&
  item.children.length === 0 &&
  !item.kind.startsWith("container.");

export const isExposure = (kind: string) => /^imaging\.take\w*Exposures?$/.test(kind);

export function numberParam(node: Node, key: string): number | null {
  const value = node.params?.[key];
  return typeof value === "number" && Number.isFinite(value) ? value : null;
}

export function textParam(node: Node, key: string): string | null {
  const value = node.params?.[key];
  return typeof value === "string" && value !== "" ? value : null;
}

export interface Progress {
  steps: number;
  stepsDone: number;
  frames: number;
  framesDone: number;
  /** Exposure time still to take; `null` when loops or expressions leave it open. */
  remainingS: number | null;
}

export function progress(tree: Tree, states: ReadonlyMap<string, NodeState>): Progress {
  const total: Progress = { steps: 0, stepsDone: 0, frames: 0, framesDone: 0, remainingS: 0 };
  for (const item of tree.order) {
    if (item.active && item.list === "conditions" && !item.inTrigger) total.remainingS = null;
    if (item.kind === "container.scheduler" && item.active) total.remainingS = null;
    if (!isStep(item)) continue;
    const state = states.get(item.id);
    total.steps += 1;
    if (settled(state)) total.stepsDone += 1;
    if (!isExposure(item.kind)) continue;
    const raw = item.node.params?.count;
    const count = raw === undefined ? 1 : numberParam(item.node, "count");
    if (count === null) {
      total.remainingS = null;
      continue;
    }
    const step = repetition(state?.detail);
    const done =
      state?.status === "finished"
        ? count
        : state?.status === "running" && step
          ? step.index - 1
          : 0;
    total.frames += count;
    total.framesDone += Math.min(done, count);
    const exposure = numberParam(item.node, "exposureS");
    if (state?.status === "failed" || state?.status === "skipped") continue;
    if (exposure === null) total.remainingS = null;
    else if (total.remainingS !== null) total.remainingS += Math.max(0, count - done) * exposure;
  }
  return total;
}

/** The name of the enclosing target. */
export function targetOf(item: Item): string | null {
  for (const each of [item, ...ancestors(item)]) {
    if (each.kind === "container.deepSkyObject" || each.kind === "container.schedulerVisit") {
      const name = textParam(each.node, "name") ?? textParam(each.node, "targetName");
      if (name) return name;
    }
  }
  return null;
}

const AREAS = new Set(["container.startArea", "container.targetArea", "container.endArea"]);

/** The index to move an instruction to, one place up or down in its container. */
export function moveIndex(item: Item, by: -1 | 1): number | null {
  if (!item.parent || item.list !== "items" || AREAS.has(item.kind)) return null;
  const index = item.index + by;
  return index >= 0 && index < item.siblings ? index : null;
}

/** The item a refused start names, from `kind (id): reason`. */
export function parseIssue(message: string): { id: string | null; reason: string } {
  const match = /^\S+ \(([0-9a-f-]{36})\): (.*)$/s.exec(message);
  return match ? { id: match[1] ?? null, reason: match[2] ?? message } : { id: null, reason: message };
}

/** `05 35 17`, `05:35:17`, `5.588h` or `5.588` hours, as degrees. */
export function parseRa(text: string): number | null {
  const hours = sexagesimal(text.trim().replace(/h$/i, ""));
  return hours !== null && hours >= 0 && hours < 24 ? hours * 15 : null;
}

/** `-05 23 28` or `-5.39` degrees. */
export function parseDec(text: string): number | null {
  const degrees = sexagesimal(text.trim().replace(/°$/, ""));
  return degrees !== null && Math.abs(degrees) <= 90 ? degrees : null;
}

function sexagesimal(text: string): number | null {
  const sign = /^[-−]/.test(text) ? -1 : 1;
  const parts = text
    .replace(/^[+\-−]/, "")
    .split(/[\s:hms°′″'"]+/)
    .filter(Boolean)
    .map((part) => (/^\d+([.,]\d+)?$/.test(part) ? Number(part.replace(",", ".")) : NaN));
  if (parts.length < 1 || parts.length > 3 || parts.some(Number.isNaN)) return null;
  const [whole = 0, minutes = 0, seconds = 0] = parts;
  if (minutes >= 60 || seconds >= 60) return null;
  return sign * (whole + minutes / 60 + seconds / 3600);
}
