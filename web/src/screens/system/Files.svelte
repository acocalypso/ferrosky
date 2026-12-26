<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* The file roots of the daemon, read only. The folder is in the address. */
  import { api, unwrap } from "$core/api";
  import { t } from "$core/i18n.svelte";
  import { resource } from "$core/resource.svelte";
  import { route } from "$core/router.svelte";
  import { EmptyState } from "$ui";
  import Folder from "./Folder.svelte";
  import Load from "./Load.svelte";
  import { filesRoute } from "./logic";

  const roots = resource(async (signal) => (await unwrap(api.GET("/files", { signal }))).roots);
  const root = $derived(route.segments[2]);
  const path = $derived(route.segments.slice(3).join("/"));
</script>

<Load res={roots}>
  {#snippet children(data)}
    {#if data.length === 0}
      <EmptyState icon="image" title={t("system.files.noRoots")} message={t("system.files.noRootsHint")} />
    {:else if !root}
      <ul>
        {#each data as name (name)}<li><a href="#{filesRoute(name, '')}">{name}</a></li>{/each}
      </ul>
    {:else}
      {#key `${root}/${path}`}
        <Folder {root} {path} />
      {/key}
    {/if}
  {/snippet}
</Load>

<style>
  ul {
    list-style: none;
  }

  a {
    display: flex;
    align-items: center;
    min-height: var(--control-height);
    border-bottom: var(--stroke-line) solid var(--color-line-subtle);
    overflow-wrap: anywhere;
  }
</style>
