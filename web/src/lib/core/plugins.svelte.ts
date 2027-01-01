// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// The panels of the running plugins, shared by all screens. A panel that did not change keeps its
// readings and input, also while another screen is shown.

import { ApiProblem, api, pluginCall, unwrap } from "./api";
import { onDaemonChange } from "./daemon";
import { onResync, subscribe, type ServerEvent } from "./events";
import {
  extendLine,
  formFields,
  parsePanels,
  pointer,
  safeRoute,
  sources,
  withDefaults,
  type Item,
  type Method,
  type Panel,
  type Placement,
  type Point,
  type Source,
} from "./panels";
import { session } from "./session.svelte";

const RETRY_MS = 15_000;

/** The answer of a route or of a picture. */
export type Outcome<T> = { ok: true; value: T } | { ok: false; error: unknown };

class Reading {
  value = $state.raw<Outcome<unknown> | undefined>(undefined);
  readAt: number | null = null;
  pending = false;
  /** A call happened while reading: the answer on its way may be old. */
  again = false;
  constructor(public everyS: number) {}
}

/** What an item keeps. */
export class ItemState {
  /** Latest payload of the item's event. */
  event = $state.raw<unknown>(undefined);
  /** The lines of a chart. */
  lines = $state.raw<ReadonlyArray<readonly Point[]>>([]);
  /** The fields of a form. */
  form = $state.raw<Record<string, unknown>>({});
  picture = $state.raw<Outcome<Blob> | undefined>(undefined);
  pictureAt: number | null = null;
  picturePending = false;
  /** A call is under way. */
  pending = $state(false);
  /** How the last call ended. */
  answer = $state.raw<Outcome<null> | undefined>(undefined);
}

const route = (plugin: string, path: string) => {
  // Never anywhere else than below the own routes of the plugin.
  if (!safeRoute(path)) throw new ApiProblem(0, { reason: "bad-response" });
  return `/plugins/${encodeURIComponent(plugin)}/api${path}`;
};

/** An SVG or HTML answer must never become a document of this origin. */
async function picture(blob: Blob): Promise<Blob> {
  const head = new Uint8Array(await blob.slice(0, 4).arrayBuffer());
  const png = head[0] === 0x89 && head[1] === 0x50 && head[2] === 0x4e && head[3] === 0x47;
  const jpeg = head[0] === 0xff && head[1] === 0xd8 && head[2] === 0xff;
  if (!png && !jpeg) throw new ApiProblem(0, { reason: "bad-response" });
  return new Blob([blob], { type: png ? "image/png" : "image/jpeg" });
}

let nextKey = 0;

/** One panel with its readings. */
export class PanelView {
  readonly key = ++nextKey;
  readonly items: ItemState[];
  readonly routes = new Map<string, Reading>();
  private readonly since = Date.now();
  private readonly signature: string;

  constructor(
    readonly plugin: string,
    readonly name: string,
    readonly panel: Panel,
  ) {
    this.signature = JSON.stringify([name, panel]);
    this.items = panel.items.map((item) => {
      const state = new ItemState();
      for (const source of sources(item)) {
        if (!("route" in source)) continue;
        const known = this.routes.get(source.route);
        if (known) known.everyS = Math.min(known.everyS, source.everyS);
        else this.routes.set(source.route, new Reading(source.everyS));
      }
      if (item.type === "chart") state.lines = item.series.map(() => []);
      if (item.type === "form") {
        const names = new Set(formFields(item.schema).map((field) => field.path[0]));
        const defaults = withDefaults(item.schema, {}) as Record<string, unknown>;
        state.form = Object.fromEntries(Object.entries(defaults).filter(([key]) => names.has(key)));
      }
      return state;
    });
  }

  shows(plugin: string, name: string, panel: Panel): boolean {
    return this.plugin === plugin && this.signature === JSON.stringify([name, panel]);
  }

  /** Start the readings that are due. Called while the panel is on the screen. */
  tick(now = Date.now()): void {
    const due = (at: number | null, everyS: number | undefined) =>
      at === null || (everyS !== undefined && now - at >= everyS * 1000);
    for (const [path, reading] of this.routes) {
      if (!reading.pending && due(reading.readAt, reading.everyS)) void this.read(path, reading);
    }
    this.panel.items.forEach((item, index) => {
      const state = this.items[index];
      if (item.type !== "image" || !state) return;
      if (!state.picturePending && due(state.pictureAt, item.everyS)) void this.load(item.route, state);
    });
  }

  private async read(path: string, reading: Reading): Promise<void> {
    reading.pending = true;
    reading.again = false;
    let outcome: Outcome<unknown>;
    try {
      const blob = await pluginCall("GET", route(this.plugin, path));
      outcome = { ok: true, value: JSON.parse(await blob.text()) as unknown };
    } catch (error) {
      outcome = {
        ok: false,
        error: error instanceof SyntaxError ? new ApiProblem(0, { reason: "bad-response" }) : error,
      };
    }
    reading.pending = false;
    reading.readAt = reading.again ? null : Date.now();
    reading.value = outcome;
    if (outcome.ok) this.feed((source) => "route" in source && source.route === path, outcome.value);
  }

  private async load(path: string, state: ItemState): Promise<void> {
    state.picturePending = true;
    try {
      state.picture = { ok: true, value: await picture(await pluginCall("GET", route(this.plugin, path))) };
    } catch (error) {
      state.picture = { ok: false, error };
    }
    state.picturePending = false;
    state.pictureAt = Date.now();
  }

  /** Call a route for a button or form, then read all routes again. */
  async call(index: number, method: Method, path: string, body: unknown): Promise<void> {
    const state = this.items[index];
    if (!state || state.pending) return;
    state.pending = true;
    state.answer = undefined;
    try {
      await pluginCall(method, route(this.plugin, path), body);
      state.answer = { ok: true, value: null };
    } catch (error) {
      state.answer = { ok: false, error };
    }
    state.pending = false;
    for (const reading of this.routes.values()) {
      reading.readAt = null;
      reading.again = true;
    }
  }

  /** Take the event `name` of this plugin. */
  event(name: string, data: unknown): void {
    const wanted = (source: Source) => "event" in source && source.event === name;
    this.panel.items.forEach((item: Item, index) => {
      const state = this.items[index];
      if (state && sources(item).some(wanted)) state.event = data;
    });
    this.feed(wanted, data);
  }

  private feed(wanted: (source: Source) => boolean, value: unknown): void {
    const now = (Date.now() - this.since) / 1000;
    this.panel.items.forEach((item, index) => {
      const state = this.items[index];
      if (item.type !== "chart" || !state || !item.series.some((s) => wanted(s.source))) return;
      state.lines = item.series.map((series, i) => {
        const line = state.lines[i] ?? [];
        if (!wanted(series.source)) return line;
        return extendLine(line, pointer(value, series.source.pointer), now, item.points);
      });
    });
  }

  /** The value of a source: the answer, an error, or nothing yet. */
  value(index: number, source: Source): Outcome<unknown> | undefined {
    let whole: unknown;
    if ("route" in source) {
      const answer = this.routes.get(source.route)?.value;
      if (!answer?.ok) return answer;
      whole = answer.value;
    } else {
      whole = this.items[index]?.event;
    }
    const value = pointer(whole, source.pointer);
    return value === undefined ? undefined : { ok: true, value };
  }
}

let views = $state.raw<PanelView[]>([]);
/** The plugins were read at least once. */
let known = $state(false);
/** Names by id, also of plugins that stopped: their open page keeps its title. */
let names = $state.raw<Readonly<Record<string, string>>>({});
let users = 0;
let started = false;
let loading = false;
let stale = false;
let generation = 0;
let retry: ReturnType<typeof setTimeout> | undefined;

async function described() {
  const list = await unwrap(api.GET("/plugins"));
  // A plugin that does not run has registered nothing.
  const showing = list.items.filter((plugin) => (plugin.registered?.panels.length ?? 0) > 0);
  const found = await Promise.all(
    showing.map(async (plugin) => {
      try {
        const ui = await unwrap(api.GET("/plugins/{id}/ui", { params: { path: { id: plugin.id } } }));
        return { id: plugin.id, name: plugin.name, panels: parsePanels(ui.panels) };
      } catch (error) {
        // It can stop between the two calls; the event of that starts another reading.
        if (error instanceof ApiProblem && error.status >= 400 && error.status < 500) return null;
        throw error;
      }
    }),
  );
  return found.filter((plugin) => plugin !== null);
}

/** Read the panels of all running plugins. */
export async function reloadPanels(): Promise<void> {
  clearTimeout(retry);
  if (loading) {
    stale = true;
    return;
  }
  loading = true;
  stale = false;
  const mine = generation;
  try {
    const found = await described();
    if (mine === generation) {
      const before = [...views];
      known = true;
      names = { ...names, ...Object.fromEntries(found.map((plugin) => [plugin.id, plugin.name])) };
      views = found.flatMap((plugin) =>
        plugin.panels.map((panel) => {
          const same = before.findIndex((view) => view.shows(plugin.id, plugin.name, panel));
          return same < 0 ? new PanelView(plugin.id, plugin.name, panel) : (before.splice(same, 1)[0] as PanelView);
        }),
      );
    }
  } catch (error) {
    if (mine === generation) {
      // A refusal stays; without a usable answer the panels stay and it asks again.
      if (error instanceof ApiProblem && error.status >= 400 && error.status < 500) {
        views = [];
        known = true;
      } else if (users > 0) retry = setTimeout(() => void reloadPanels(), RETRY_MS);
    }
  }
  loading = false;
  if (stale) await reloadPanels();
}

function receive(event: ServerEvent): void {
  if (event.topic === "plugin.state") {
    void reloadPanels();
    return;
  }
  for (const view of views) {
    const prefix = `plugin.${view.plugin}.`;
    if (event.topic.startsWith(prefix)) view.event(event.topic.slice(prefix.length), event.data);
  }
}

/** Forget everything (another daemon, or a test). */
export function resetPanels(): void {
  generation += 1;
  clearTimeout(retry);
  views = [];
  known = false;
  names = {};
}

onDaemonChange(resetPanels);

/** The panels of a place, for a component. Loads them and keeps them current. */
export function usePanels(placement: Placement): { readonly list: PanelView[] } {
  $effect(() => {
    if (session.capabilities?.pluginsAvailable !== true) return;
    if (!started) {
      started = true;
      subscribe(["plugin.*"], receive);
      onResync(() => {
        if (users > 0) void reloadPanels();
      });
    }
    users += 1;
    // Changes may have passed while no screen asked; unchanged panels keep their state.
    void Promise.resolve().then(reloadPanels);
    return () => {
      users -= 1;
      if (users === 0) clearTimeout(retry);
    };
  });
  return {
    get list() {
      return views.filter((view) => view.panel.placement === placement);
    },
  };
}

/** The running plugins with a page of their own, for the navigation, in the order of the plugins. */
export function pluginPages(): { id: string; name: string }[] {
  const pages = new Map<string, string>();
  for (const view of views) if (view.panel.placement === "toolsPage") pages.set(view.plugin, view.name);
  return [...pages].map(([id, name]) => ({ id, name }));
}

/** The name of a plugin that showed something since the page was loaded. */
export const pluginName = (id: string): string | undefined => (Object.hasOwn(names, id) ? names[id] : undefined);

/** Whether it is known which plugins show something. */
export const pluginsKnown = (): boolean => known;
