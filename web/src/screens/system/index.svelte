<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* System: an overview with the way into each part, one sub-route per part. */
  import type { Component } from "svelte";
  import { t } from "$core/i18n.svelte";
  import { route } from "$core/router.svelte";
  import Access from "./Access.svelte";
  import Diagnostics from "./Diagnostics.svelte";
  import Events from "./Events.svelte";
  import Files from "./Files.svelte";
  import Instances from "./Instances.svelte";
  import Jobs from "./Jobs.svelte";
  import Notify from "./Notify.svelte";
  import Overview from "./Overview.svelte";
  import Plugins from "./Plugins.svelte";
  import Safety from "./Safety.svelte";
  import Settings from "./Settings.svelte";
  import SiteTime from "./SiteTime.svelte";
  import Update from "./Update.svelte";

  const PARTS: Record<string, Component> = {
    safety: Safety,
    jobs: Jobs,
    events: Events,
    site: SiteTime,
    settings: Settings,
    files: Files,
    notifications: Notify,
    access: Access,
    instances: Instances,
    plugins: Plugins,
    update: Update,
    diagnostics: Diagnostics,
  };
  const part = $derived(route.segments[1] ?? "");
  const Part = $derived(Object.hasOwn(PARTS, part) ? PARTS[part] : undefined);
</script>

{#if Part}
  <div class="page">
    <div class="head">
      <a href="#/system">← {t("system.back")}</a>
      <h2>{t(`system.part.${part}`)}</h2>
    </div>
    <Part />
  </div>
{:else}
  <Overview parts={Object.keys(PARTS)} />
{/if}

<style>
  .page {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
    min-width: 0;
  }

  .head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 0 var(--space-4);
  }

  .head a {
    display: inline-flex;
    align-items: center;
    min-height: var(--hit-min);
  }
</style>
