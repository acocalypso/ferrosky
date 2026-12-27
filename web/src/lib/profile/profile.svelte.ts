// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// The active profile with changes that are shown at once and saved in the background.

import { api, ApiProblem, unwrap } from "$core/api";
import { problemText } from "$core/i18n.svelte";
import { resource } from "$core/resource.svelte";
import { toast } from "$ui";
import { at, difference, nest } from "./sheets";

interface Loaded {
  id: string;
  name: string;
  settings: unknown;
}

type Answer = { errors?: { pointer: string; message: string }[] } | undefined;

/** Call it while a component starts. */
export function profileSettings() {
  const loaded = resource<Loaded>(
    async (signal) => {
      const { id, name, settings } = await unwrap(api.GET("/profiles/active", { signal }));
      return { id, name, settings };
    },
    { topics: ["settings.changed", "profile.activated"] },
  );
  /** Values on their way, or refused by the daemon. */
  let pending = $state.raw<Record<string, unknown>>({});
  let errors = $state.raw<Record<string, string>>({});
  let undo = $state.raw<{ profile: string; pointer: string; value: unknown }[]>([]);
  let queue: Promise<void> = Promise.resolve();

  const without = <T>(record: Record<string, T>, key: string) =>
    Object.fromEntries(Object.entries(record).filter(([k]) => k !== key));

  const value = (pointer: string): unknown =>
    pointer in pending ? pending[pointer] : at(loaded.data?.settings, pointer);

  async function send(profile: string, pointer: string, next: unknown): Promise<void> {
    if (profile !== loaded.data?.id) return;
    const patch = difference(at(loaded.data.settings, pointer), next);
    try {
      if (patch !== undefined) {
        // The patch holds only this change, so it may land on top of those of other clients.
        const answer = await api.PATCH("/profiles/{id}/settings", {
          params: { path: { id: profile } },
          headers: { "Content-Type": "application/merge-patch+json" },
          body: nest(pointer, patch),
        });
        if (!answer.response.ok) {
          const listed = (answer.error as Answer)?.errors ?? [];
          const own = listed.find((e) => e.pointer === pointer || e.pointer.startsWith(`${pointer}/`)) ?? listed[0];
          const text = own?.message ?? problemText(ApiProblem.from(answer.response.status, answer.error));
          errors = { ...errors, [pointer]: text };
          undo = undo.filter((step) => step.pointer !== pointer);
          return;
        }
        await loaded.reload();
      }
    } catch (error) {
      toast({ tone: "danger", text: problemText(error) });
    }
    if (pending[pointer] === next) pending = without(pending, pointer);
  }

  function change(pointer: string, next: unknown): void {
    const profile = loaded.data?.id;
    if (!profile) return;
    errors = without(errors, pointer);
    pending = { ...pending, [pointer]: next };
    queue = queue.then(() => send(profile, pointer, next));
  }

  return {
    resource: loaded,
    /** The settings with the changes on their way. */
    get settings(): unknown {
      const document = structuredClone(loaded.data?.settings ?? {}) as Record<string, unknown>;
      for (const [pointer, next] of Object.entries(pending)) {
        const keys = pointer.split("/").slice(1);
        const last = keys.pop() as string;
        let node = document;
        for (const key of keys) node = (node[key] ??= {}) as Record<string, unknown>;
        node[last] = next;
      }
      return document;
    },
    value,
    error: (pointer: string): string | undefined => errors[pointer],
    /** Refuse a value here, before it is sent. */
    refuse(pointer: string, text: string): void {
      errors = { ...errors, [pointer]: text };
    },
    set(pointer: string, next: unknown): void {
      const before = value(pointer);
      if (difference(before, next) === undefined) {
        errors = without(errors, pointer);
        return;
      }
      undo = [...undo.slice(-49), { profile: loaded.data?.id ?? "", pointer, value: before }];
      change(pointer, next);
    },
    get canUndo(): boolean {
      return undo.some((step) => step.profile === loaded.data?.id);
    },
    undo(): void {
      const step = undo.at(-1);
      undo = undo.slice(0, -1);
      if (step && step.profile === loaded.data?.id) change(step.pointer, step.value);
    },
  };
}

export type ProfileSettings = ReturnType<typeof profileSettings>;
