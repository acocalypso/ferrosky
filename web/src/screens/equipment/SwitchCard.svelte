<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import { api, unwrap, type Schemas } from "$core/api";
  import { formatNumber } from "$core/format";
  import { t } from "$core/i18n.svelte";
  import { Card, NumberInput, Stat, Switch } from "$ui";
  import { actions, blocked, type SwitchState } from "./live.svelte";
  import DeviceSettings from "./DeviceSettings.svelte";

  interface Props {
    state: SwitchState;
    reload: () => void;
  }
  let { state: device, reload }: Props = $props();

  const act = actions(() => reload());
  const channels = $derived(device.status?.channels);
  const reason = $derived(blocked());
  const extra = $derived(reason ? { disabledReason: reason } : {});

  const binary = (c: Schemas["SwitchChannelDto"]) => c.min === 0 && c.max === 1 && (c.step ?? 1) === 1;
  function set(id: string, value: number) {
    void act.run(id, () => unwrap(api.PUT("/devices/switch/channels/{id}", { params: { path: { id } }, body: { value } })));
  }
</script>

<Card title={t("equipment.kind.switch")}>
  <p class="name">{device.device?.displayName}</p>
  {#if !channels}
    <p>{t("equipment.waiting")}</p>
  {:else if channels.length === 0}
    <p>{t("equipment.noChannels")}</p>
  {:else}
    {#each channels as channel (channel.id)}
      {#if !channel.writable}
        <Stat label={channel.name} value={formatNumber(channel.value)} unit={channel.unit ?? ""} />
      {:else if binary(channel)}
        <Switch label={channel.name} checked={channel.value >= 0.5} onLabel={t("equipment.on")} offLabel={t("equipment.off")} busy={act.busy(channel.id)} {...extra} onchange={(on) => set(channel.id, on ? 1 : 0)} />
      {:else}
        <NumberInput label={channel.name} unit={channel.unit ?? ""} value={channel.value} min={channel.min} max={channel.max} invalidText={t("equipment.invalidNumber")} rangeText={t("equipment.range", { min: channel.min, max: channel.max })} help={t("equipment.range", { min: channel.min, max: channel.max })} {...extra} onchange={(v) => v !== null && set(channel.id, v)} />
      {/if}
    {/each}
  {/if}
  <DeviceSettings kind="switch" />
</Card>

<style>
  .name {
    color: var(--color-ink-muted);
    overflow-wrap: anywhere;
  }
</style>
