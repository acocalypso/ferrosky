<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* The name of this instance; with several running it leads to the others. */
  import { api, unwrap, type Schemas } from "$core/api";
  import { openInstance } from "$core/handover";
  import { problemText, t } from "$core/i18n.svelte";
  import { deviceName } from "$core/native";
  import { resource } from "$core/resource.svelte";
  import { route } from "$core/router.svelte";
  import { session } from "$core/session.svelte";
  import { Badge, Button, Dialog, Icon, toast } from "$ui";

  type Instance = Schemas["LocalInstanceDto"];
  let { name, host }: { name: string; host: string } = $props();

  const list = resource((signal) => unwrap(api.GET("/system/instances", { signal })));
  // The daemon sends no events about the others, so a new one shows up with the next page.
  let seen = route.path;
  $effect(() => {
    if (route.path === seen) return;
    seen = route.path;
    void list.reload();
  });
  const running = $derived(
    (list.data?.instances ?? []).filter((instance: Instance) => instance.current || instance.state === "running"),
  );
  // The way in to another instance needs full access.
  const choice = $derived(session.phase === "online" && session.can("admin") && running.length > 1);

  let open = $state(false);
  let working = $state<string | null>(null);

  function show() {
    open = true;
    void list.reload();
  }

  async function go(instance: Instance) {
    working = instance.name;
    try {
      const params = { path: { name: instance.name } };
      const body = { clientName: deviceName() };
      openInstance(await unwrap(api.POST("/system/instances/{name}/access", { params, body })));
      open = false;
    } catch (error) {
      toast({ tone: "danger", text: problemText(error) });
    } finally {
      working = null;
    }
  }
</script>

{#snippet label()}{name}{#if host}<span class="host">{` · ${host}`}</span>{/if}{/snippet}

{#if choice}
  <button type="button" class="switch" aria-haspopup="dialog" aria-label={t("shell.instance.switch", { name: host ? `${name} · ${host}` : name })} onclick={show}>
    <span class="name">{@render label()}</span>
    <Icon name="chevron-down" size={18} />
  </button>
{:else}
  <span class="name">{@render label()}</span>
{/if}

<Dialog bind:open title={t("shell.instance.title")} closeLabel={t("shell.instance.close")}>
  <ul>
    {#each running as instance (instance.name)}
      <li>
        <strong>{instance.name}</strong>
        {#if instance.current}
          <Badge label={t("shell.instance.here")} />
        {:else}
          <Button busy={working === instance.name} aria-label={t("system.inst.open", { name: instance.name })} onclick={() => void go(instance)}>{t("system.inst.short.open")}</Button>
        {/if}
      </li>
    {/each}
  </ul>
</Dialog>

<style>
  .switch {
    display: flex;
    align-items: center;
    gap: var(--space-1);
    min-width: var(--hit-min);
    min-height: var(--hit-min);
    padding: 0 var(--space-2);
    border: var(--stroke-line) solid var(--color-line);
    border-radius: var(--radius-control);
    background: none;
    color: inherit;
    font: inherit;
    cursor: pointer;
  }

  .switch:hover {
    background: var(--color-hover);
  }

  .switch > :global(svg) {
    flex: none;
  }

  .name {
    min-width: 0;
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
  }

  .host {
    color: var(--color-ink-muted);
    font-weight: var(--weight-body);
  }

  ul {
    display: grid;
    gap: var(--space-2);
    list-style: none;
  }

  li {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-3);
    min-height: var(--hit-min);
  }

  li strong {
    min-width: 0;
    overflow-wrap: anywhere;
  }

  /* Landscape phone: one row to save height; a single instance needs no name there. */
  @media (max-height: 500px) and (min-width: 600px) {
    .switch {
      max-width: 9rem;
    }

    .switch .host {
      display: none;
    }

    .name:not(.switch .name) {
      position: absolute;
      width: 1px;
      height: 1px;
      clip-path: inset(50%);
    }
  }
</style>
