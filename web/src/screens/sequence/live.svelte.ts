// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// The loaded sequence as it runs: definition, run status, item statuses and the actions.

import { SvelteMap } from "svelte/reactivity";
import { api, ApiProblem, unwrap, type Schemas } from "$core/api";
import { onResync, subscribe } from "$core/events";
import { problemText } from "$core/i18n.svelte";
import { resource } from "$core/resource.svelte";
import { toast } from "$ui";
import { applyEvent, indexTree, parseIssue, type Node, type NodeState, type ServerEvent } from "./model";

export interface Issue {
  id: string | null;
  reason: string;
}

export type EditOutcome = "saved" | "conflict" | "failed";

const TOPICS = ["sequence.state", "sequence.node"];

export function createLive() {
  const state = resource((signal) => unwrap(api.GET("/sequencer/state", { signal })), {
    topics: ["sequence.state", "sequence.changed"],
  });
  const definition = resource(async (signal) => {
    const result = await api.GET("/sequencer/tree", { signal });
    const doc = await unwrap(Promise.resolve(result));
    const revision = result.response.headers.get("etag")?.replace(/^(W\/)?"|"$/g, "") ?? "";
    return { root: doc.root, revision, tree: indexTree(doc.root) };
  });
  const advice = resource((signal) => unwrap(api.GET("/sequencer/advice", { signal })), {
    topics: ["sequence.changed", "settings.changed", "profile.activated", "device.connected", "device.disconnected"],
  });
  const jobs = resource(
    (signal) => unwrap(api.GET("/jobs", { params: { query: { state: "running" } }, signal })),
    {
      topics: ["job.created", "job.progress", "job.finished"],
      reduce: (data, event) => {
        if (event.topic !== "job.progress") return undefined;
        const { id, progress } = event.data as unknown as Pick<Schemas["Job"], "id" | "progress">;
        if (!data.items.some((job) => job.id === id)) return data;
        return { ...data, items: data.items.map((job) => (job.id === id ? { ...job, progress } : job)) };
      },
    },
  );
  const types = resource((signal) => unwrap(api.GET("/sequencer/item-types", { signal })));
  const displayNames = $derived(new Map((types.data ?? []).map((type) => [type.kind, type.displayName])));
  const unavailable = $derived(
    new Set(
      (types.data ?? [])
        .filter((type) => type.availability.status !== "available")
        .map((type) => type.kind),
    ),
  );

  const nodes = new SvelteMap<string, NodeState>();
  let complete = $state(true);
  let issue = $state.raw<Issue | null>(null);
  let pending = $state<"start" | "stop" | "skip" | "load" | "edit" | null>(null);
  let stopping = $state(false);
  let skipping = $state<string | null>(null);

  // Statuses: a snapshot when joining, then the live events.
  let applied = 0;
  let buffer: ServerEvent[] | null = [];
  let controller: AbortController | null = null;
  const unknown = new Set<string>();

  function take(event: ServerEvent): void {
    if (event.seq <= applied) return;
    applied = event.seq;
    if (applyEvent(nodes, event, definition.data?.tree ?? null)) {
      // An item the loaded definition lacks, e.g. added by the night scheduler.
      const id = String(event.data.id);
      if (!unknown.has(id)) {
        unknown.add(id);
        void definition.reload();
      }
    }
  }

  async function join(): Promise<void> {
    controller?.abort();
    const current = new AbortController();
    controller = current;
    buffer = [];
    try {
      const known = await unwrap(api.GET("/sequencer/nodes", { signal: current.signal }));
      if (current !== controller) return;
      nodes.clear();
      for (const { id, state } of known.nodes) nodes.set(id, state);
      applied = known.lastSeq;
      complete = true;
    } catch {
      if (current !== controller) return;
      complete = false;
    }
    const waiting = buffer ?? [];
    buffer = null;
    waiting.forEach(take);
  }

  const unsubscribe = subscribe(TOPICS, (event) => (buffer ? buffer.push(event) : take(event)));
  const unresync = onResync(() => {
    applied = 0;
    void definition.reload();
    void join();
  });
  $effect(() => () => {
    controller?.abort();
    unsubscribe();
    unresync();
  });
  void join();

  // The definition follows the revision of the run state, once per new revision.
  let followed = "";
  $effect(() => {
    const revision = state.data?.structureRevision;
    if (!revision || !definition.data || definition.loading || revision === followed) return;
    followed = revision;
    if (revision !== definition.data.revision) {
      issue = null;
      void definition.reload();
    }
  });

  $effect(() => {
    if (state.data && state.data.status !== "running") {
      stopping = false;
      skipping = null;
    }
  });
  $effect(() => {
    if (skipping && nodes.get(skipping)?.status !== "running") skipping = null;
  });

  function failed(error: unknown): void {
    toast({ tone: "danger", text: problemText(error) });
  }

  async function start(): Promise<boolean> {
    pending = "start";
    issue = null;
    try {
      const result = await api.POST("/sequencer/start", { body: {} });
      if (!result.response.ok) {
        const body = result.error as { errors?: { message: string }[] } | undefined;
        const first = body?.errors?.[0]?.message;
        if (result.response.status === 422 && first) {
          issue = parseIssue(first);
          return false;
        }
        throw ApiProblem.from(result.response.status, result.error);
      }
      await state.reload();
      return true;
    } catch (error) {
      failed(error);
      return false;
    } finally {
      pending = null;
    }
  }

  async function stop(): Promise<void> {
    pending = "stop";
    try {
      await unwrap(api.POST("/sequencer/stop"));
      // Only accepted: the run still finishes what it is doing.
      stopping = true;
      await state.reload();
    } catch (error) {
      failed(error);
    } finally {
      pending = null;
    }
  }

  async function skip(id: string): Promise<void> {
    pending = "skip";
    try {
      await unwrap(api.POST("/sequencer/skip", { body: { id } }));
      skipping = id;
    } catch (error) {
      failed(error);
    } finally {
      pending = null;
    }
  }

  async function load(id: string): Promise<boolean> {
    return replace({ id });
  }

  /** Replace the loaded sequence with a stored entry or a document. */
  async function replace(body: { id: string } | Schemas["SequenceDoc"]): Promise<boolean> {
    pending = "load";
    try {
      const revision = definition.data?.revision;
      await unwrap(
        api.POST("/sequencer/load", {
          body,
          ...(revision ? { params: { header: { "If-Match": `"${revision}"` } } } : {}),
        }),
      );
      issue = null;
      await Promise.all([state.reload(), definition.reload()]);
      return true;
    } catch (error) {
      if (error instanceof ApiProblem && error.status === 412) await definition.reload();
      failed(error);
      return false;
    } finally {
      pending = null;
    }
  }

  /**
   * One edit against the revision the user looked at. A change by someone else in between is
   * never overwritten: the definition is loaded again and `conflict` returned.
   */
  async function edit(
    run: (ifMatch: string) => Promise<{ data?: unknown; error?: unknown; response: Response }>,
    revision: string,
  ): Promise<EditOutcome> {
    pending = "edit";
    try {
      await unwrap(run(`"${revision}"`));
      issue = null;
      await Promise.all([definition.reload(), state.reload()]);
      return "saved";
    } catch (error) {
      if (error instanceof ApiProblem && (error.status === 412 || error.status === 404)) {
        await Promise.all([definition.reload(), state.reload()]);
        return "conflict";
      }
      failed(error);
      return "failed";
    } finally {
      pending = null;
    }
  }

  const patch = (id: string, body: Schemas["NodePatch"], revision: string) =>
    edit(
      (match) =>
        api.PATCH("/sequencer/nodes/{id}", {
          params: { path: { id }, header: { "If-Match": match } },
          body,
        }),
      revision,
    );

  const move = (id: string, parent: string, index: number, revision: string) =>
    edit(
      (match) =>
        api.POST("/sequencer/nodes/{id}/move", {
          params: { path: { id }, header: { "If-Match": match } },
          body: { parent, list: "items", index },
        }),
      revision,
    );

  const setTarget = (body: Schemas["TargetRequest"], revision: string) =>
    edit(
      (match) => api.PUT("/sequencer/target", { params: { header: { "If-Match": match } }, body }),
      revision,
    );

  return {
    state,
    definition,
    advice,
    jobs,
    nodes,
    get displayNames() {
      return displayNames;
    },
    get unavailable() {
      return unavailable;
    },
    /** Statuses of finished steps are complete. */
    get complete() {
      return complete;
    },
    get issue() {
      return issue;
    },
    get pending() {
      return pending;
    },
    get stopping() {
      return stopping;
    },
    get skipping() {
      return skipping;
    },
    get running() {
      return state.data?.status === "running";
    },
    start,
    stop,
    skip,
    load,
    replace,
    patch,
    move,
    setTarget,
  };
}

export type Live = ReturnType<typeof createLive>;
export type { Node };
