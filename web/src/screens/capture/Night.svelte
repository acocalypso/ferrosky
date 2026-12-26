<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* Course of the night: star size, star count, background and guiding of every light frame. */
  import { onDestroy } from "svelte";
  import { api, unwrap } from "$core/api";
  import { subscribe } from "$core/events";
  import { problemText, t } from "$core/i18n.svelte";
  import { resource } from "$core/resource.svelte";
  import { navigate } from "$core/router.svelte";
  import { Button, ErrorState, Skeleton } from "$ui";
  import NightChart from "./NightChart.svelte";
  import { VALUES, describe, filtersOf, loadNight, look, valueOf, type Value } from "./night";

  /** Shortest time between two requests, for series of short exposures. */
  const INTERVAL_MS = 5000;

  const night = resource((signal) =>
    loadNight((cursor) =>
      unwrap(
        api.GET("/images", { params: { query: { type: "light", limit: 500, cursor } }, signal }),
      ),
    ),
  );
  const items = $derived(night.data ?? []);

  let timer: ReturnType<typeof setTimeout> | undefined;
  function later() {
    timer ??= setTimeout(() => {
      timer = undefined;
      void night.reload();
    }, INTERVAL_MS);
  }
  const unsubscribe = subscribe(["image.captured", "image.saved", "image.deleted"], later);
  $effect(() => {
    // The analysis of a new picture ends some time after the exposure.
    const newest = night.data?.at(-1);
    if (newest && !newest.stats && Date.now() - Date.parse(newest.capturedAt) < 3_600_000) later();
  });
  onDestroy(() => {
    unsubscribe();
    clearTimeout(timer);
  });

  let wanted = $state<Record<Value, boolean>>({ hfr: true, stars: true, background: false, guiding: false });
  // A value nobody measured has no switch.
  const known = $derived(VALUES.filter((value) => items.some((image) => valueOf(value, image) !== null)));
  const shown = $derived(known.filter((value) => wanted[value]));
  const filters = $derived(filtersOf(items));

  /** Chosen with the buttons; the newest without one. */
  let picked = $state<string | null>(null);
  let pointed = $state<string | null>(null);
  const at = $derived.by(() => {
    const found = items.findIndex((image) => image.id === picked);
    return found < 0 ? items.length - 1 : found;
  });
  const described = $derived(items.find((image) => image.id === pointed) ?? items[at]);
  const name = (value: Value) => t(`capture.night.${value}`);
  const open = (id: string) => navigate(`/capture?image=${id}`);
</script>

{#if night.error}
  <ErrorState
    title={t("capture.listFailed")}
    message={problemText(night.error)}
    retryLabel={t("capture.retry")}
    onretry={() => void night.reload()}
  />
{/if}
{#if !night.data}
  {#if !night.error}<Skeleton label={t("capture.loading")} lines={4} />{/if}
{:else if described}
  <div class="night">
    <div class="row" role="group" aria-label={t("capture.night.values")}>
      {#each known as value (value)}
        <Button aria-pressed={wanted[value]} onclick={() => (wanted[value] = !wanted[value])}>{name(value)}</Button>
      {/each}
    </div>
    <div class="row">
      <Button disabled={at === 0} onclick={() => (picked = items[at - 1]?.id ?? null)}>{t("capture.older")}</Button>
      <Button disabled={at === items.length - 1} onclick={() => (picked = items[at + 1]?.id ?? null)}>
        {t("capture.newer")}
      </Button>
      <Button variant="primary" onclick={() => open(items[at]!.id)}>{t("capture.night.open")}</Button>
    </div>
    <p class="details tabular" data-testid="night-details">{describe(described, name)}</p>
    {#if filters.length > 1 || filters[0] !== ""}
      <ul aria-label={t("capture.filter")}>
        {#each filters as filter, index (filter)}
          <li>
            <svg width="16" height="16" aria-hidden="true">
              <path d={look(index).marker(8, 8)} style:stroke={look(index).color} />
            </svg>
            {filter || t("capture.night.noFilter")}
          </li>
        {/each}
      </ul>
    {/if}
    {#each shown as value (value)}
      <NightChart
        {value}
        {items}
        {filters}
        chosen={described.id}
        onpoint={(id) => (pointed = id)}
        onopen={open}
      />
    {:else}
      <p>{t(known.length > 0 ? "capture.night.choose" : "capture.night.noValues")}</p>
    {/each}
  </div>
{:else}
  <p>{t("capture.night.empty")}</p>
{/if}

<style>
  .night {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
    min-width: 0;
  }

  .row,
  ul {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-2) var(--space-4);
    list-style: none;
  }

  li {
    display: inline-flex;
    align-items: center;
    gap: var(--space-1);
  }

  li path {
    fill: none;
    stroke-width: 1.75;
  }

  /* Two lines, so the charts stay in place while the pointer moves over them. */
  .details {
    min-height: 3em;
    overflow-wrap: anywhere;
  }
</style>
