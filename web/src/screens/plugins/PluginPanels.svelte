<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* The panels of plugins at one place, or those of one plugin. Nothing at all while there is none. */
  import type { Placement } from "$core/panels";
  import { usePanels } from "$core/plugins.svelte";
  import { t } from "$core/i18n.svelte";
  import PluginPanel from "./PluginPanel.svelte";

  let { placement, plugin }: { placement: Placement; plugin?: string } = $props();

  // svelte-ignore state_referenced_locally
  const panels = usePanels(placement);
  const list = $derived(plugin === undefined ? panels.list : panels.list.filter((view) => view.plugin === plugin));
</script>

{#if list.length > 0}
  <div class={["plugin-panels", placement]}>
    {#if placement === "rigTab"}<h2>{t("plugins.fromPlugins")}</h2>{/if}
    <div class="stack">
      {#each list as view (view.key)}
        <PluginPanel {view} level={placement === "rigTab" ? 3 : 2} />
      {/each}
    </div>
  </div>
{/if}

<style>
  .plugin-panels {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
    min-width: 0;
  }

  h2 {
    font-size: var(--text-title);
  }

  .stack {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(min(100%, 21rem), 1fr));
    gap: var(--space-section);
    align-items: start;
  }

  .imagingSide .stack {
    grid-template-columns: minmax(0, 1fr);
  }
</style>
