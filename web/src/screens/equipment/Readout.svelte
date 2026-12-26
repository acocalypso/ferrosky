<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import { t } from "$core/i18n.svelte";
  import { Segmented, Select, Switch } from "$ui";

  interface Props {
    modes: string[];
    value: number | null | undefined;
    disabledReason?: string | undefined;
    onchange: (mode: number) => void;
  }
  let { modes, value, disabledReason, onchange }: Props = $props();
  const conversion = $derived(modes[0] === "Low conversion gain" && modes[1] === "High conversion gain");
  const half = $derived(modes.length / 2);
  const paired = $derived(Number.isInteger(half) && modes.slice(0, half).every((m, i) => modes[i + half] === m + " + Ultra mode"));
  const count = $derived(paired ? half : modes.length);
  const ultra = $derived(paired && value != null && value >= count);
</script>

{#if conversion && value != null}
  <Segmented
    label={t("equipment.conversion")}
    value={String(value % count)}
    options={modes.slice(0, count).map((name, i) => ({ value: String(i), label: i === 0 ? t("equipment.lowGain") : i === 1 ? t("equipment.highGain") : name }))}
    {disabledReason}
    onchange={(v) => onchange(Number(v) + (ultra ? count : 0))}
  />
  {#if paired}
    <Switch label={t("equipment.ultra")} checked={ultra} onLabel={t("equipment.on")} offLabel={t("equipment.off")} {disabledReason} onchange={(on) => onchange((value ?? 0) % count + (on ? count : 0))} />
  {/if}
{:else if modes[0] === "Normal" && modes[1] === "Ultra mode" && modes.length === 2}
  <Switch label={t("equipment.ultra")} checked={value === 1} onLabel={t("equipment.on")} offLabel={t("equipment.off")} {disabledReason} onchange={(on) => onchange(Number(on))} />
{:else}
  <Select label={t("equipment.readoutMode")} value={String(value ?? "")} options={modes.map((label, i) => ({ value: String(i), label }))} placeholder={t("equipment.noValue")} closeLabel={t("equipment.close")} emptyText={t("equipment.noValue")} {disabledReason} onchange={(v) => onchange(Number(v))} />
{/if}
