<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* Choose some of the values of a catalogue property. */
  import { t } from "$core/i18n.svelte";
  import { formatNumber } from "$core/format";
  import { Button } from "$ui";
  import { toggled, type Facet } from "./logic";

  interface Props {
    label: string;
    facets: readonly Facet[];
    /** `null` is all. */
    chosen: string[] | null;
  }
  let { label, facets, chosen = $bindable() }: Props = $props();
  const keys = $derived(facets.map((facet) => facet.key));
  const count = $derived(chosen === null ? keys.length : keys.filter((key) => chosen?.includes(key)).length);
</script>

<fieldset>
  <legend>{label} <span class="count">{t("atlas.filter.count", { chosen: count, total: keys.length })}</span></legend>
  <div class="all">
    <Button onclick={() => (chosen = null)}>{t("atlas.filter.all")}</Button>
    <Button onclick={() => (chosen = [])}>{t("atlas.filter.none")}</Button>
  </div>
  {#each facets as facet (facet.key)}
    <label>
      <input type="checkbox" checked={chosen === null || chosen.includes(facet.key)} onchange={() => (chosen = toggled(chosen, keys, facet.key))} />
      <span class="name">{facet.name}</span>
      <span class="count">{formatNumber(facet.count, 0)}</span>
    </label>
  {/each}
</fieldset>

<style>
  fieldset {
    border: 0;
    min-width: 0;
  }
  legend {
    font-weight: var(--weight-strong);
  }
  .all {
    display: flex;
    gap: var(--space-2);
    margin: var(--space-2) 0;
  }
  .all > :global(*) {
    flex: 1;
  }
  label {
    display: flex;
    align-items: center;
    gap: var(--space-2);
    min-height: var(--hit-min);
    cursor: pointer;
  }
  input {
    width: 1.25rem;
    height: 1.25rem;
  }
  .name {
    flex: 1;
    overflow-wrap: anywhere;
  }
  .count {
    font-weight: var(--weight-body);
    font-variant-numeric: tabular-nums;
  }
</style>
