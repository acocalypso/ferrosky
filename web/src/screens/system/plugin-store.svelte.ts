// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { ApiProblem, api, unwrap, upload, type Schemas } from "$core/api";
import { problemText } from "$core/i18n.svelte";
import { runJob, type Job } from "$core/jobs.svelte";
import { resource } from "$core/resource.svelte";

export type Plugin = Schemas["PluginDto"];
export type Entry = Schemas["PluginCatalogEntryDto"];
export type Release = Schemas["PluginCatalogReleaseDto"];

function parts(version: string): { core: number[]; pre: string } {
  const [plain = ""] = version.split("+");
  const dash = plain.indexOf("-");
  const core = (dash < 0 ? plain : plain.slice(0, dash)).split(".").map(Number);
  return { core, pre: dash < 0 ? "" : plain.slice(dash + 1) };
}

/** Whether `version` is newer than `than` (semantic versions). */
export function isNewer(version: string, than: string): boolean {
  const a = parts(version);
  const b = parts(than);
  for (let i = 0; i < 3; i += 1) {
    const difference = (a.core[i] ?? 0) - (b.core[i] ?? 0);
    if (difference !== 0) return difference > 0;
  }
  // A version with a suffix comes before the finished one.
  if (a.pre === "" || b.pre === "") return a.pre === "" && b.pre !== "";
  return a.pre.localeCompare(b.pre, "en", { numeric: true }) > 0;
}

/** The newest release that this Ferrosky can run. */
export function newest(entry: Entry): Release | undefined {
  return entry.releases
    .filter((release) => release.compatible)
    .reduce<Release | undefined>((best, next) => (!best || isNewer(next.version, best.version) ? next : best), undefined);
}

/** Whether every word of the search is in the entry. */
export function matches(entry: Entry, search: string): boolean {
  const text = [entry.id, entry.description, entry.owner, ...(entry.categories ?? [])].join(" ").toLowerCase();
  return search.toLowerCase().split(/\s+/).every((word) => text.includes(word));
}

/** The two files of an upload: the package and its signature. */
export function sortFiles(files: readonly File[]): { archive?: File; signature?: File } {
  const signature = files.find((file) => file.name.endsWith(".minisig"));
  const archive = files.find((file) => /\.(zip|tar\.gz|tgz)$/.test(file.name));
  return { ...(archive ? { archive } : {}), ...(signature ? { signature } : {}) };
}

type Outcome = "installed" | "removed" | "changed" | "cancelled";

/** The installed plugins, the catalogue, and the one change under way. */
export class PluginStore {
  readonly installed = resource(async (signal) => (await unwrap(api.GET("/plugins", { signal }))).items, {
    topics: ["plugin.state"],
  });
  readonly catalogue = resource((signal) => unwrap(api.GET("/plugins/catalog", { signal })));
  /** Id of the plugin that changes now; `upload` for a file. */
  working = $state<string | null>(null);
  /** How the last change ended. */
  ended = $state.raw<{ id: string; outcome: Outcome } | { id: string; error: string } | null>(null);

  /** The newest release for an installed plugin, when it is not the installed one. */
  update(plugin: Plugin): Release | undefined {
    const entry = this.catalogue.data?.entries.find((e) => e.id === plugin.id);
    const release = entry && newest(entry);
    return release && isNewer(release.version, plugin.version) ? release : undefined;
  }

  private async change(id: string, outcome: Outcome, act: () => Promise<unknown>): Promise<boolean> {
    if (this.working !== null) return false;
    this.working = id;
    this.ended = null;
    try {
      await act();
      this.ended = { id, outcome };
      return true;
    } catch (error) {
      const refused = error instanceof ApiProblem && error.reason === "operation-cancelled";
      this.ended = refused ? { id, outcome: "cancelled" } : { id, error: problemText(error) };
      return false;
    } finally {
      this.working = null;
      await Promise.all([this.installed.reload(), this.catalogue.reload()]);
    }
  }

  private job(id: string, outcome: Outcome, start: () => Promise<Job>): Promise<boolean> {
    return this.change(id, outcome, () => runJob(start).done);
  }

  install(id: string) {
    return this.job(id, "installed", () => unwrap(api.POST("/plugins/install", { body: { id } })) as Promise<Job>);
  }

  updateNow(id: string) {
    return this.job(id, "installed", () => {
      const params = { path: { id } };
      return unwrap(api.POST("/plugins/{id}/update", { params, body: {} })) as Promise<Job>;
    });
  }

  rollback(id: string) {
    return this.job(id, "installed", () => unwrap(api.POST("/plugins/{id}/rollback", { params: { path: { id } } })) as Promise<Job>);
  }

  remove(id: string) {
    return this.job(id, "removed", () => unwrap(api.DELETE("/plugins/{id}", { params: { path: { id } } })) as Promise<Job>);
  }

  turnOn(id: string) {
    return this.change(id, "changed", () => unwrap(api.POST("/plugins/{id}/enable", { params: { path: { id } } })));
  }

  turnOff(id: string) {
    return this.change(id, "changed", () => unwrap(api.POST("/plugins/{id}/disable", { params: { path: { id } } })));
  }

  start(id: string) {
    return this.change(id, "changed", () => unwrap(api.POST("/plugins/{id}/start", { params: { path: { id } } })));
  }

  /** Install a package file; one of an installed plugin updates it. */
  installFile(archive: File, signature: File, publicKey: string) {
    const form = () => {
      const data = new FormData();
      data.append("archive", archive, archive.name);
      data.append("signature", signature, signature.name);
      if (publicKey) data.append("publicKey", publicKey);
      return data;
    };
    return this.job("upload", "installed", async () => {
      try {
        return await upload("/plugins/install", form());
      } catch (error) {
        const installed = error instanceof ApiProblem && error.reason === "plugin-already-installed";
        if (!installed || !error.args?.plugin) throw error;
        return upload(`/plugins/${encodeURIComponent(error.args.plugin)}/update`, form());
      }
    });
  }
}
