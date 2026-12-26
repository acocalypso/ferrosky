<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* What happens to one plugin now, or how the last change ended. */
  import { t } from "$core/i18n.svelte";
  import { ProgressBar } from "$ui";
  import type { PluginStore } from "./plugin-store.svelte";

  let { store, id }: { store: PluginStore; id: string } = $props();
  const ended = $derived(store.ended?.id === id ? store.ended : null);
</script>

<div aria-live="polite">
  {#if store.working === id}
    <ProgressBar label={t("system.plugins.working")} />
  {:else if ended && "error" in ended}
    <p class="problem">{ended.error}</p>
  {:else if ended && ended.outcome !== "changed"}
    <p>{t(`system.plugins.ended.${ended.outcome}`)}</p>
  {/if}
</div>

<style>
  p {
    overflow-wrap: anywhere;
  }

  .problem {
    color: var(--color-danger);
  }
</style>
