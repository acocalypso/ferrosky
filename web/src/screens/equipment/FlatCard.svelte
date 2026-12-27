<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import { api, unwrap } from "$core/api";
  import { t } from "$core/i18n.svelte";
  import type { Job } from "$core/jobs.svelte";
  import { Button, Card, NumberInput, Stat, Switch } from "$ui";
  import { actions, blocked, type FlatState } from "./live.svelte";
  import Progress from "./Progress.svelte";
  import DeviceSettings from "./DeviceSettings.svelte";

  interface Props {
    state: FlatState;
    jobs: Job[];
    reload: () => void;
  }
  let { state: device, jobs, reload }: Props = $props();

  const act = actions(() => reload());
  const caps = $derived(device.capabilities);
  const status = $derived(device.status);
  const reason = $derived(blocked());
  const extra = $derived(reason ? { disabledReason: reason } : {});
  const job = $derived(jobs.find((j) => j.resources.includes("flatDevice")));
  const moving = $derived(Boolean(status?.cover === "moving" || job));
  const lit = $derived(status?.calibrator != null && status.calibrator !== "off" && status.calibrator !== "unknown");

  const open = () => act.job("open", () => unwrap(api.POST("/devices/flat-device/cover/open")));
  const close = () => act.job("close", () => unwrap(api.POST("/devices/flat-device/cover/close")));
  const halt = () => void act.run("halt", () => unwrap(api.POST("/devices/flat-device/cover/halt")));
  const light = (enabled: boolean) => void act.run("light", () => unwrap(api.PUT("/devices/flat-device/light", { body: { enabled } })));
  const brightness = (value: number) => void act.run("brightness", () => unwrap(api.PUT("/devices/flat-device/brightness", { body: { brightness: Math.round(value) } })));
</script>

<Card title={t("equipment.kind.flatDevice")}>
  <p class="name">{device.device?.displayName}</p>
  {#if status && caps}
    <div class="stats">
      <Stat label={t("equipment.cover")} value={status.cover ? t(`equipment.coverState.${status.cover}`) : null} missingText={t("equipment.noValue")} />
      <Stat label={t("equipment.brightness")} value={status.brightness ?? null} missingText={t("equipment.noValue")} />
    </div>
    {#if moving}
      <Progress label={t("equipment.moving")} fraction={job?.progress.fraction} {...caps.canHaltCover ? { haltLabel: t("equipment.haltCover"), onhalt: halt, halting: act.busy("halt"), reason } : {}} />
    {/if}
    {#if caps.canSetCover}
      <div class="row">
        <Button disabled={moving || status.cover === "open"} {...extra} onclick={open}>{t("equipment.openCover")}</Button>
        <Button disabled={moving || status.cover === "closed"} {...extra} onclick={close}>{t("equipment.closeCover")}</Button>
      </div>
    {/if}
    {#if caps.canSetLight}
      <Switch label={t("equipment.light")} checked={lit} onLabel={t("equipment.on")} offLabel={t("equipment.off")} busy={act.busy("light")} {...extra} onchange={light} />
    {/if}
    {#if caps.maxBrightness}
      <NumberInput label={t("equipment.targetBrightness")} value={status.brightness ?? null} min={0} max={caps.maxBrightness} decimals={0} invalidText={t("equipment.invalidNumber")} rangeText={t("equipment.range", { min: 0, max: caps.maxBrightness })} help={t("equipment.range", { min: 0, max: caps.maxBrightness })} {...extra} onchange={(v) => v !== null && brightness(v)} />
    {/if}
  {:else}
    <p>{t("equipment.waiting")}</p>
  {/if}
  <DeviceSettings kind="flatDevice" />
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
  .row {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-2);
  }
  .row > :global(.fs-btn) {
    flex: 1 1 8rem;
  }
</style>
