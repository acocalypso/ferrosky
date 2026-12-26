<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* Find an object of the map by name or number, or a place by its coordinates. */
  import type { SelectedTarget } from "@acocalypso/celestia-atlas";
  import { formatDec, formatNumber, formatRa } from "$core/format";
  import { t } from "$core/i18n.svelte";
  import { Button, List, TextInput } from "$ui";
  import { parsePair, type Position } from "../targets/logic";
  import { lineOf, typeName } from "./names";
  import type { Sky } from "./sky.svelte";

  interface Props {
    sky: Sky;
    onpick: (target: SelectedTarget) => void;
    onplace: (position: Position) => void;
  }
  let { sky, onpick, onplace }: Props = $props();

  let text = $state("");
  let wanted = $state("");
  // The index has 21,000 objects: not at every key on a small computer.
  $effect(() => {
    const next = text.trim();
    const wait = setTimeout(() => (wanted = next), 150);
    return () => clearTimeout(wait);
  });
  const pair = $derived(parsePair(text));
  const results = $derived(wanted ? (sky.viewer.search(wanted) as SelectedTarget[]) : []);
  const place = (target: SelectedTarget) => target.uid ?? target.id ?? target.name;

  function first(event: SubmitEvent) {
    event.preventDefault();
    if (pair) return onplace(pair);
    const found = (sky.viewer.search(text.trim()) as SelectedTarget[])[0];
    if (found) onpick(found);
  }
</script>

<div class="find">
  <form role="search" onsubmit={first}>
    <TextInput label={t("atlas.find")} help={t("atlas.findHelp")} type="search" bind:value={text} maxlength={100} />
  </form>
  {#if pair}
    <Button variant="primary" onclick={() => onplace(pair)}>{t("targets.useCoordinates", { ra: formatRa(pair.raDeg), dec: formatDec(pair.decDeg) })}</Button>
  {:else if wanted}
    <p role="status" class={{ "sr-only": results.length > 0 }}>{results.length ? t("targets.matches", { count: results.length }) : t("atlas.findNone")}</p>
    <List label={t("targets.results")} items={results} key={place} onselect={onpick}>
      {#snippet row(object)}
        <span class="name">{lineOf(object)}</span>
        <span class="meta">{[typeName(object.objectType ?? object.type), Number.isFinite(object.magnitude ?? object.mag) ? `${formatNumber(object.magnitude ?? object.mag, 1)} mag` : ""].filter(Boolean).join(", ")}</span>
      {/snippet}
    </List>
  {/if}
</div>

<style>
  .find {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
  }
  .name {
    display: block;
    font-weight: var(--weight-strong);
  }
  .meta {
    display: block;
    font-size: var(--text-caption);
  }
</style>
