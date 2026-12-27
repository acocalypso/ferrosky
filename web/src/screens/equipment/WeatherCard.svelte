<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import { formatNumber } from "$core/format";
  import { t } from "$core/i18n.svelte";
  import { Card, Stat } from "$ui";
  import type { WeatherState } from "./live.svelte";
  import DeviceSettings from "./DeviceSettings.svelte";

  let { state: device }: { state: WeatherState } = $props();
  const readings = $derived(device.status?.readings);
</script>

<Card title={t("equipment.kind.weather")}>
  <p class="name">{device.device?.displayName}</p>
  {#if !readings}
    <p>{t("equipment.waiting")}</p>
  {:else if readings.length === 0}
    <p>{t("equipment.noReadings")}</p>
  {:else}
    <div class="stats">
      {#each readings as reading (reading.sensor)}
        <Stat label={t(`equipment.sensor.${reading.sensor}`)} value={reading.value == null ? null : formatNumber(reading.value, reading.sensor === "pressure" ? 0 : 1)} unit={t(`equipment.unit.${reading.unit}`)} missingText={t("equipment.noValue")} />
      {/each}
    </div>
  {/if}
  <DeviceSettings kind="weather" />
</Card>

<style>
  .name {
    color: var(--color-ink-muted);
    overflow-wrap: anywhere;
  }
  .stats {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(8rem, 1fr));
    gap: var(--space-3);
  }
</style>
