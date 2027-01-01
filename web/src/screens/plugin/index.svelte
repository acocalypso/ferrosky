<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* The own page of a plugin. It stays open while the plugin restarts. */
  import { t } from "$core/i18n.svelte";
  import { pluginPages, pluginsKnown } from "$core/plugins.svelte";
  import { navigate, route } from "$core/router.svelte";
  import { session } from "$core/session.svelte";
  import { Button, EmptyState, Skeleton } from "$ui";
  import PluginPanels from "../plugins/PluginPanels.svelte";

  const id = $derived(route.segments[1] ?? "");
  const runs = $derived(pluginPages().some((plugin) => plugin.id === id));
  const waiting = $derived(
    session.capabilities === null || (session.capabilities?.pluginsAvailable === true && !pluginsKnown()),
  );
</script>

{#if runs}
  <PluginPanels placement="toolsPage" plugin={id} />
{:else if waiting}
  <Skeleton label={t("shell.loading")} />
{:else}
  <EmptyState icon="plugin" title={t("plugins.gone")} message={t("plugins.goneHint")}>
    {#snippet action()}
      <Button onclick={() => navigate("/system/plugins")}>{t("plugins.manage")}</Button>
    {/snippet}
  </EmptyState>
{/if}
