<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import Brand from "./Brand.svelte";
  import { t } from "$core/i18n.svelte";
  import { pluginPages, usePanels } from "$core/plugins.svelte";
  import { route } from "$core/router.svelte";
  import { Dialog, Icon } from "$ui";
  import { AREAS, ICONS, PRIMARY, type Area } from "./routes";
  import Settings from "./Settings.svelte";

  interface Props {
    current: Area | null;
  }
  let { current }: Props = $props();

  /* All areas fit only on a large window; otherwise the rest are behind "More". */
  const query = window.matchMedia?.("(min-width: 900px) and (min-height: 640px)");
  let full = $state(query?.matches ?? false);
  $effect(() => {
    const change = () => (full = query?.matches ?? false);
    query?.addEventListener("change", change);
    return () => query?.removeEventListener("change", change);
  });

  // Keeps the list of plugins current on every screen.
  usePanels("toolsPage");
  const plugins = $derived(pluginPages());

  let more = $state(false);
  let settings = $state(false);
  const shown = $derived(full ? AREAS : PRIMARY);
  const rest = $derived(AREAS.filter((area) => !PRIMARY.includes(area)));
  const inMore = $derived(!full && current !== null && !PRIMARY.includes(current));
</script>

{#snippet link(area: Area)}
  <a href={area === "home" ? "#/" : `#/${area}`} aria-current={current === area ? "page" : undefined} onclick={() => (more = false)}>
    <Icon name={ICONS[area]} />
    <span>{t(`shell.area.${area}`)}</span>
  </a>
{/snippet}

{#snippet pluginLink(plugin: { id: string; name: string })}
  {const here = $derived(current === "plugin" && route.segments[1] === plugin.id)}
  <a href="#/plugin/{encodeURIComponent(plugin.id)}" title={plugin.name} aria-current={here ? "page" : undefined} onclick={() => (more = false)}>
    <Icon name={ICONS.plugin} />
    <span class="plugin">{plugin.name}</span>
  </a>
{/snippet}

<nav aria-label={t("shell.navigation")}>
  <div class="brand"><Brand /></div>
  <ul>
    {#each shown as area (area)}<li>{@render link(area)}</li>{/each}
    {#if full}
      {#each plugins as plugin (plugin.id)}<li>{@render pluginLink(plugin)}</li>{/each}
    {/if}
    <li>
      <button
        type="button"
        class={[inMore && "current"]}
        aria-haspopup="dialog"
        onclick={() => (full ? (settings = true) : (more = true))}
      >
        <Icon name={full ? "settings" : "more"} />
        <span>{t(full ? "shell.settings" : "shell.more")}</span>
      </button>
    </li>
  </ul>
</nav>

<Dialog bind:open={more} title={t("shell.more")} closeLabel={t("shell.close")}>
  <ul class="more">
    {#each rest as area (area)}<li>{@render link(area)}</li>{/each}
    {#each plugins as plugin (plugin.id)}<li>{@render pluginLink(plugin)}</li>{/each}
  </ul>
  <h3>{t("shell.settings")}</h3>
  <Settings />
</Dialog>
<Dialog bind:open={settings} title={t("shell.settings")} closeLabel={t("shell.close")}>
  <Settings />
</Dialog>

<style>
  nav {
    background: var(--color-surface);
    border-top: var(--stroke-line) solid var(--color-line-subtle);
    padding-bottom: var(--safe-bottom);
  }

  ul {
    display: flex;
    list-style: none;
  }

  nav li {
    flex: 1 1 0;
    min-width: 0;
  }

  a,
  button {
    position: relative;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 2px;
    width: 100%;
    min-height: 56px;
    padding: var(--space-1) 2px;
    border: 0;
    background: transparent;
    color: var(--color-ink);
    /* Five labels must fit 360 px, also in the larger night type. */
    font-size: min(var(--text-caption), 3.3vw);
    line-height: 1.2;
    text-align: center;
    text-decoration: none;
    overflow-wrap: anywhere;
    cursor: pointer;
  }

  /* The name comes from the plugin and can be long. */
  .plugin {
    display: -webkit-box;
    max-width: 100%;
    overflow: hidden;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 2;
    line-clamp: 2;
  }

  /* Current: bar, filled background and weight, not colour alone. */
  a[aria-current="page"],
  button.current {
    background: var(--color-selection);
    color: var(--color-on-selection);
    font-weight: var(--weight-strong);
  }

  a[aria-current="page"]::before,
  button.current::before {
    content: "";
    position: absolute;
    inset: 0 8px auto;
    height: 4px;
    background: currentColor;
  }

  .more {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(6.5rem, 1fr));
    gap: var(--space-2);
  }

  .more a {
    border: var(--stroke-line) solid var(--color-line-subtle);
    border-radius: var(--radius-control);
  }

  @media (min-width: 900px), (orientation: landscape) and (max-height: 500px) {
    nav {
      border-top: 0;
      border-right: var(--stroke-line) solid var(--color-line-subtle);
      overflow-y: auto;
      min-height: 0;
      width: 6.5rem;
    }

    a,
    button {
      font-size: var(--text-caption);
    }

    nav ul {
      flex-direction: column;
    }

    nav li {
      flex: none;
    }

    nav a[aria-current="page"]::before,
    nav button.current::before {
      inset: 8px auto 8px 0;
      width: 4px;
      height: auto;
    }
  }

  .brand {
    display: none;
  }

  nav :is(a, button) {
    color: var(--color-ink-muted);
  }

  nav :is(a[aria-current], button.current) {
    color: var(--color-accent);
    background: color-mix(in srgb, var(--color-accent) 10%, var(--color-surface));
  }

  @media (hover: hover) {
    nav :is(a, button):hover {
      color: var(--color-ink);
      background: var(--color-hover);
    }
  }

  @media (min-width: 1050px) and (min-height: 640px) {
    nav {
      width: 11.5rem;
      display: flex;
      flex-direction: column;
    }

    .brand {
      display: flex;
      padding-inline: var(--space-4);
      min-height: 61px;
      border-bottom: var(--stroke-line) solid var(--color-line-subtle);
    }

    nav ul {
      flex: 1;
      gap: var(--space-1);
      padding: var(--space-3) var(--space-2);
    }

    nav li:last-child {
      margin-top: auto;
      padding-top: var(--space-2);
      border-top: var(--stroke-line) solid var(--color-line-subtle);
    }

    nav :is(a, button) {
      flex-direction: row;
      justify-content: flex-start;
      padding: var(--space-2) var(--space-3);
      min-height: var(--hit-min);
      gap: var(--space-3);
      font-size: var(--text-label);
      border-radius: var(--radius-control);
      text-align: start;
    }
  }
</style>
