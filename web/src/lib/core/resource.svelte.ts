// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { ApiProblem } from "./api";
import { onResync, subscribe, type ServerEvent } from "./events";
import { session } from "./session.svelte";

export interface ResourceOptions<T> {
  /** Topics that change the data. */
  topics?: readonly string[];
  /**
   * New data for an event; return `data` unchanged to ignore it or `undefined` to reload.
   * It may see an event that the loaded data already contains. Without it every event reloads.
   */
  reduce?: (data: T, event: ServerEvent) => T | undefined;
}

export interface Resource<T> {
  readonly data: T | undefined;
  readonly error: ApiProblem | null;
  readonly loading: boolean;
  /** `data` is shown but may be outdated: offline, or the last reload failed. */
  readonly stale: boolean;
  reload(): Promise<void>;
  /** Only needed when created outside a component. */
  destroy(): void;
}

/** Data loaded from the daemon and kept current by events. Cleans up with its component. */
export function resource<T>(
  load: (signal: AbortSignal) => Promise<T>,
  options: ResourceOptions<T> = {},
): Resource<T> {
  const { topics = [], reduce } = options;
  let data = $state.raw<T | undefined>(undefined);
  let error = $state.raw<ApiProblem | null>(null);
  let loading = $state(false);
  let current: AbortController | null = null;
  let buffered: ServerEvent[] = [];
  let dirty = false;
  let destroyed = false;

  async function reload(): Promise<void> {
    if (destroyed) return;
    current?.abort();
    const controller = new AbortController();
    current = controller;
    buffered = [];
    dirty = false;
    loading = true;
    try {
      let next: T = await load(controller.signal);
      if (controller !== current) return;
      for (const event of buffered) {
        const reduced = reduce?.(next, event);
        if (reduced === undefined) dirty = true;
        else next = reduced;
      }
      data = next;
      error = null;
    } catch (e) {
      if (controller !== current) return;
      error = e instanceof ApiProblem ? e : new ApiProblem(0, { detail: String(e) });
      dirty = false;
    }
    current = null;
    loading = false;
    buffered = [];
    if (dirty) await reload();
  }

  function receive(event: ServerEvent): void {
    // An event during a load is applied to its result, so a steady stream cannot starve it.
    if (current) {
      if (reduce) buffered.push(event);
      else dirty = true;
      return;
    }
    const next = data === undefined ? undefined : reduce?.(data, event);
    if (next === undefined) void reload();
    else data = next;
  }

  const unsubscribe = topics.length > 0 ? subscribe(topics, receive) : undefined;
  const unresync = onResync(() => void reload());

  function destroy(): void {
    destroyed = true;
    current?.abort();
    current = null;
    unsubscribe?.();
    unresync();
  }

  try {
    $effect(() => destroy);
  } catch {
    // Not inside a component: the caller owns `destroy`.
  }
  void reload();

  return {
    get data() {
      return data;
    },
    get error() {
      return error;
    },
    get loading() {
      return loading;
    },
    get stale() {
      return data !== undefined && (error !== null || session.phase === "offline");
    },
    reload,
    destroy,
  };
}
