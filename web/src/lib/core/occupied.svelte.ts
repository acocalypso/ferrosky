// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { api, unwrap, type Schemas } from "./api";
import { t } from "./i18n.svelte";
import { resource } from "./resource.svelte";

/** Why nothing else can be started while one of these jobs runs, also between its pictures. */
export function occupiedText(jobs: readonly Pick<Schemas["Job"], "kind">[]): string | undefined {
  const runs = (kind: string) => jobs.some((job) => job.kind === kind);
  if (runs("sequence.run")) return t("core.occupied.sequence");
  return runs("flats.run") ? t("core.occupied.flats") : undefined;
}

/** Follows whether a sequence or a flat run uses the equipment. */
export function occupied(): { readonly reason: string | undefined } {
  const jobs = resource(
    async (signal) => (await unwrap(api.GET("/jobs", { params: { query: { state: "running" } }, signal }))).items,
    { topics: ["job.created", "job.finished"] },
  );
  return {
    get reason() {
      return occupiedText(jobs.data ?? []);
    },
  };
}
