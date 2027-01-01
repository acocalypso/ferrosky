<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* What is installed and what can be added. The page of a plugin has its own entry in the navigation. */
  import { t } from "$core/i18n.svelte";
  import { session } from "$core/session.svelte";
  import { EmptyState } from "$ui";
  import PluginFind from "./PluginFind.svelte";
  import PluginList from "./PluginList.svelte";
  import { PluginStore } from "./plugin-store.svelte";

  const store = new PluginStore();
</script>

{#if session.capabilities?.pluginsAvailable === true}
  <PluginList {store} />
  <PluginFind {store} />
{:else}
  <EmptyState icon="plugin" title={t("system.plugins.unavailable")} message={t("system.missingHint")} />
{/if}
