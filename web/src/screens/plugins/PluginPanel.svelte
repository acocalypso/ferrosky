<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* One panel. Its routes are read only while it is on the screen and the page is visible. */
  import { untrack } from "svelte";
  import { t } from "$core/i18n.svelte";
  import type { PanelView } from "$core/plugins.svelte";
  import { session } from "$core/session.svelte";
  import { Card } from "$ui";
  import PluginItem from "./PluginItem.svelte";

  let { view, level }: { view: PanelView; level: 2 | 3 } = $props();

  let host: HTMLDivElement | undefined = $state();
  let onScreen = $state(false);

  $effect(() => {
    if (!host) return;
    if (!globalThis.IntersectionObserver) {
      onScreen = true;
      return;
    }
    const observer = new IntersectionObserver((entries) => {
      onScreen = entries.at(-1)?.isIntersecting ?? false;
    });
    observer.observe(host);
    return () => observer.disconnect();
  });

  function read() {
    untrack(() => {
      if (document.visibilityState !== "hidden" && session.phase !== "offline") view.tick();
    });
  }

  $effect(() => {
    if (!onScreen) return;
    // A finished call asks for new readings at once.
    void view.items.map((item) => item.pending);
    read();
    const timer = setInterval(read, 500);
    document.addEventListener("visibilitychange", read);
    return () => {
      clearInterval(timer);
      document.removeEventListener("visibilitychange", read);
    };
  });
</script>

<div bind:this={host} class="panel">
  <Card title={view.panel.title} {level}>
    <p class="from">{t("plugins.panelOf", { plugin: view.name })}</p>
    {#each view.panel.items as item, index (index)}
      {#if view.items[index]}
        <PluginItem {view} {item} {index} state={view.items[index]} level={level === 2 ? 3 : 4} />
      {/if}
    {/each}
  </Card>
</div>

<style>
  .panel {
    min-width: 0;
  }

  .from {
    color: var(--color-ink-muted);
    font-size: var(--text-caption);
    overflow-wrap: anywhere;
  }
</style>
