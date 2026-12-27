<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import { api, unwrap } from "$core/api";
  import { formatNumber } from "$core/format";
  import { t } from "$core/i18n.svelte";
  import type { Job } from "$core/jobs.svelte";
  import { Button, Card, NumberInput, Stat, Switch } from "$ui";
  import { actions, blocked, type FocuserState } from "./live.svelte";
  import Progress from "./Progress.svelte";
  import DeviceSettings from "./DeviceSettings.svelte";

  interface Props {
    state: FocuserState;
    jobs: Job[];
    reload: () => void;
  }
  let { state: device, jobs, reload }: Props = $props();

  const act = actions(() => reload());
  const caps = $derived(device.capabilities);
  const status = $derived(device.status);
  const reason = $derived(blocked());
  const extra = $derived(reason ? { disabledReason: reason } : {});
  const job = $derived(jobs.find((j) => j.resources.includes("focuser")));
  const moving = $derived(Boolean(status?.moving || job || act.busy("move")));
  const steps = $derived([-500, -50, 50, 500].filter((s) => Math.abs(s) <= (caps?.maxIncrement ?? Infinity)));

  let target = $state<number | null>(null);

  const move = (body: { position: number } | { delta: number }) =>
    act.job("move", () => unwrap(api.POST("/devices/focuser/move", { body })));
  const halt = () => void act.run("halt", () => unwrap(api.POST("/devices/focuser/halt")));
</script>

<Card title={t("equipment.kind.focuser")}>
  <p class="name">{device.device?.displayName}</p>
  {#if status && caps}
    <div class="stats">
      <Stat label={t("equipment.position")} value={status.position} />
      <Stat label={t("equipment.temperature")} value={status.temperatureC == null ? null : formatNumber(status.temperatureC, 1)} unit="°C" missingText={t("equipment.noValue")} />
    </div>
    {#if moving}
      <Progress label={t("equipment.moving")} fraction={act.progress("move")?.progress?.fraction ?? job?.progress.fraction} haltLabel={t("equipment.haltFocuser")} onhalt={halt} halting={act.busy("halt")} {reason} />
    {/if}
    <div class="steps" role="group" aria-label={t("equipment.moveBy")}>
      {#each steps as step (step)}
        <Button disabled={moving} {...extra} aria-label={t(step < 0 ? "equipment.stepIn" : "equipment.stepOut", { n: Math.abs(step) })} onclick={() => move({ delta: step })}>{step > 0 ? "+" : "−"}{formatNumber(Math.abs(step))}</Button>
      {/each}
    </div>
    {#if caps.absolute}
      <div class="goto">
        <NumberInput label={t("equipment.targetPosition")} bind:value={target} min={0} max={caps.maxStep} decimals={0} invalidText={t("equipment.invalidNumber")} rangeText={t("equipment.range", { min: 0, max: caps.maxStep })} help={t("equipment.range", { min: 0, max: caps.maxStep })} {...extra} />
        <Button variant="primary" disabled={moving || target === null} {...extra} onclick={() => target !== null && move({ position: Math.round(target) })}>{t("equipment.moveTo")}</Button>
      </div>
    {/if}
    {#if caps.tempCompAvailable}
      <Switch label={t("equipment.temperatureCompensation")} checked={status.temperatureCompensation === true} onLabel={t("equipment.on")} offLabel={t("equipment.off")} busy={act.busy("comp")} {...extra} onchange={(enabled) => void act.run("comp", () => unwrap(api.PUT("/devices/focuser/temperature-compensation", { body: { enabled } })))} />
    {/if}
  {:else}
    <p>{t("equipment.waiting")}</p>
  {/if}
  <DeviceSettings kind="focuser" />
</Card>

<style>
  .name {
    color: var(--color-ink-muted);
    overflow-wrap: anywhere;
  }
  .stats,
  .steps {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(8rem, 1fr));
    gap: var(--space-3);
  }
  .steps {
    grid-template-columns: repeat(4, minmax(0, 1fr));
    gap: var(--space-2);
  }
  .goto {
    display: flex;
    flex-direction: column;
    gap: var(--space-2);
  }
</style>
