<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* One measured value of every frame of the night, as on the page of the pictures. */
  import { t } from "$core/i18n.svelte";
  import { Button, Segmented } from "$ui";
  import type { Summary } from "../capture/logic";
  import { describe, filtersOf, look, valueOf, type Value } from "../capture/night";
  import NightChart from "../capture/NightChart.svelte";

  interface Props {
    items: readonly Summary[];
    /** Values that were measured, not empty. */
    values: readonly Value[];
    zone: string | null;
    /** Why a frame needs a look, or nothing. */
    noteOf: (id: string) => string | undefined;
  }
  let { items, values, zone, noteOf }: Props = $props();

  let picked = $state<Value | null>(null);
  const value = $derived(picked && values.includes(picked) ? picked : values[0]!);
  const filters = $derived(filtersOf(items));
  const measured = $derived(items.filter((frame) => valueOf(value, frame) !== null));

  let chosen = $state<string | null>(null);
  let pointed = $state<string | null>(null);
  const at = $derived.by(() => {
    const found = measured.findIndex((frame) => frame.id === chosen);
    return found < 0 ? measured.length - 1 : found;
  });
  const frame = $derived(measured.find((one) => one.id === pointed) ?? measured[at]!);
  const name = (one: Value) => t(`capture.night.${one}`);
</script>

<Segmented
  hideLabel
  label={t("sequence.reports.value")}
  {value}
  options={values.map((one) => ({ value: one, label: name(one) }))}
  onchange={(next) => (picked = next as Value)}
/>
{#if filters.length > 1 || filters[0] !== ""}
  <ul aria-label={t("sequence.reports.filter")}>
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
<NightChart
  {value}
  {items}
  {filters}
  {zone}
  chosen={frame.id}
  onpoint={(id) => (pointed = id)}
  onopen={(id) => (chosen = id)}
/>
<div class="steps">
  <Button disabled={at === 0} onclick={() => (chosen = measured[at - 1]?.id ?? null)}>{t("capture.older")}</Button>
  <Button disabled={at === measured.length - 1} onclick={() => (chosen = measured[at + 1]?.id ?? null)}>
    {t("capture.newer")}
  </Button>
</div>
<p class="tabular" role="status">{[describe(frame, name, zone), noteOf(frame.id)].filter(Boolean).join(", ")}</p>

<style>
  .steps,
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

  path {
    fill: none;
    stroke-width: 1.75;
  }

  /* Two lines, so nothing below moves while the pointer runs over the chart. */
  p {
    min-height: 3em;
    overflow-wrap: anywhere;
  }
</style>
