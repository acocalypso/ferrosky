<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* A limiting magnitude, or none of the user's own. */
  import { formatNumber } from "$core/format";
  import { t } from "$core/i18n.svelte";
  import { Slider, Switch } from "$ui";

  interface Props {
    label: string;
    value: number | null;
    max: number;
    /** Where the slider starts when it is switched on. */
    start: number;
  }
  let { label, value = $bindable(), max, start }: Props = $props();
</script>

<div>
  <Switch label={t("atlas.limit.auto", { what: label })} checked={value === null} onchange={(auto) => (value = auto ? null : start)} />
  {#if value !== null}
    <Slider {label} bind:value={() => value ?? start, (next) => (value = next)} min={0} {max} step={0.5} unit="mag" format={(v) => formatNumber(v, 1)} />
  {/if}
</div>
