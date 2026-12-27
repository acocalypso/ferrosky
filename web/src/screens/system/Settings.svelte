<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* The same pages as the desktop app: Settings, and the devices of the profile. */
  import { api, unwrap } from "$core/api";
  import { t } from "$core/i18n.svelte";
  import { resource } from "$core/resource.svelte";
  import { route } from "$core/router.svelte";
  import { Card, Select } from "$ui";
  import ProfileSheet from "../../lib/profile/ProfileSheet.svelte";
  import { at, devices, pages, type CameraCaps } from "../../lib/profile/sheets";
  import { KINDS, pathOf, type Kind } from "../equipment/kinds";
  import NinaImport from "./NinaImport.svelte";
  import Solvers from "./Solvers.svelte";

  const PAGES = ["site", "telescope", "images", "guiding", "solvers", "planning", "planetarium", "combined", "logging"];

  const profile = resource((signal) => unwrap(api.GET("/profiles/active", { signal })), {
    topics: ["settings.changed", "profile.activated"],
  });
  const own = $derived(KINDS.filter((kind) => at(profile.data?.settings, `/devices/${kind}/deviceId`) !== null));
  const wanted = $derived(route.segments[2] ?? "");
  const current = $derived(PAGES.includes(wanted) || Object.hasOwn(devices, wanted) ? wanted : "site");
  const device = $derived(Object.hasOwn(devices, current) ? (current as Kind) : undefined);
  const page = $derived(device ? devices[device] : pages[current]);

  const name = (id: string) =>
    Object.hasOwn(devices, id)
      ? t(`equipment.kind.${id}`)
      : id === "solvers"
        ? t("system.solvers.title")
        : id === "combined"
          ? t("system.settings.combined")
          : id === "logging"
            ? t("system.settings.logging")
            : t(pages[id]?.name ?? id);

  // What the camera can do decides which of its settings have an effect.
  const camera = resource<CameraCaps | null>(
    async (signal) => {
      const read = async (kind: Kind) =>
        (await unwrap(api.GET("/devices/{kind}", { params: { path: { kind: pathOf(kind) } }, signal }))) as unknown as {
          connected: boolean;
          capabilities?: CameraCaps | null;
        };
      if (device !== "camera" && device !== "guideCamera") return null;
      const state = await read(device);
      return state.connected ? (state.capabilities ?? null) : null;
    },
    { topics: ["device.connected", "device.disconnected"] },
  );
  let asked: string | undefined;
  $effect(() => {
    if (asked !== undefined && asked !== current) void camera.reload();
    asked = current;
  });
  const go = (id: string) => (location.hash = `#/system/settings/${id}`);
</script>

{#if profile.data}<p class="muted">{t("system.settings.intro", { profile: profile.data.name })}</p>{/if}
<div class="layout">
  <nav aria-label={t("system.part.settings")}>
    <ul>
      {#each PAGES as id (id)}
        <li><a href="#/system/settings/{id}" aria-current={id === current ? "page" : undefined}>{name(id)}</a></li>
      {/each}
    </ul>
    {#if own.length > 0}
      <h3>{t("system.settings.devices")}</h3>
      <ul>
        {#each own as id (id)}
          <li><a href="#/system/settings/{id}" aria-current={id === current ? "page" : undefined}>{name(id)}</a></li>
        {/each}
      </ul>
    {/if}
  </nav>
  <div class="choice">
    <Select
      label={t("system.part.settings")}
      value={current}
      options={[...new Set([...PAGES, ...own, current])].map((id) => ({ value: id, label: name(id) }))}
      placeholder=""
      closeLabel={t("system.close")}
      emptyText=""
      onchange={go}
    />
  </div>
  <div class="page">
    {#key current}
      {#if current === "solvers"}
        <Solvers />
      {:else if page}
        <Card title={name(current)} level={3}>
          <ProfileSheet {page} camera={camera.data ?? undefined} />
          {#if current === "site"}<a href="#/system/site">{t("system.settings.syncSite")}</a>{/if}
        </Card>
      {/if}
      {#if current === "site"}<NinaImport />{/if}
    {/key}
  </div>
</div>

<style>
  .layout {
    display: grid;
    grid-template-columns: minmax(11rem, 14rem) minmax(0, 45rem);
    gap: var(--space-section);
    align-items: start;
  }

  .choice {
    display: none;
  }

  .page {
    display: flex;
    flex-direction: column;
    gap: var(--space-section);
    min-width: 0;
  }

  .page a {
    display: inline-flex;
    align-items: center;
    min-height: var(--hit-min);
  }

  ul {
    display: flex;
    flex-direction: column;
    margin: 0;
    padding: 0;
    list-style: none;
  }

  h3 {
    margin: var(--space-3) 0 var(--space-1);
    padding: 0 var(--space-3);
    color: var(--color-ink-muted);
    font-size: var(--text-label);
  }

  nav a {
    display: flex;
    align-items: center;
    min-height: var(--hit-min);
    padding: 0 var(--space-3);
    border-radius: var(--radius-control);
    color: inherit;
    text-decoration: none;
    overflow-wrap: anywhere;
  }

  nav a:hover,
  nav a[aria-current] {
    background: var(--color-raised);
  }

  nav a[aria-current] {
    font-weight: var(--weight-strong);
  }

  .muted {
    color: var(--color-ink-muted);
    overflow-wrap: anywhere;
  }

  @media (max-width: 48rem) {
    .layout {
      grid-template-columns: minmax(0, 1fr);
    }

    nav {
      display: none;
    }

    .choice {
      display: block;
    }
  }
</style>
