<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import { api, unwrap } from "$core/api";
  import { formatNumber } from "$core/format";
  import { t } from "$core/i18n.svelte";
  import type { Job } from "$core/jobs.svelte";
  import { Button, Card, NumberInput, Stat, Switch } from "$ui";
  import { actions, blocked, type RotatorState } from "./live.svelte";
  import Progress from "./Progress.svelte";
  import DeviceSettings from "./DeviceSettings.svelte";

  interface Props {
    state: RotatorState;
    jobs: Job[];
    reload: () => void;
  }
  let { state: device, jobs, reload }: Props = $props();

  const act = actions(() => reload());
  const caps = $derived(device.capabilities);
  const status = $derived(device.status);
  const reason = $derived(blocked());
  const extra = $derived(reason ? { disabledReason: reason } : {});
  const job = $derived(jobs.find((j) => j.resources.includes("rotator")));
  const moving = $derived(Boolean(status?.moving || job || act.busy("move")));
  let angle = $state<number | null>(null);
  const valid = $derived(angle !== null && angle >= 0 && angle < 360);

  const halt = () => void act.run("halt", () => unwrap(api.POST("/devices/rotator/halt")));
  const move = (path: "/devices/rotator/move" | "/devices/rotator/move-mechanical") => {
    const angleDeg = angle;
    if (angleDeg !== null) act.job("move", () => unwrap(api.POST(path, { body: { angleDeg } })));
  };
  const sync = () => {
    const angleDeg = angle;
    if (angleDeg !== null) void act.run("sync", () => unwrap(api.POST("/devices/rotator/sync", { body: { angleDeg } })));
  };
</script>

<Card title={t("equipment.kind.rotator")}>
  <p class="name">{device.device?.displayName}</p>
  {#if status && caps}
    <div class="stats">
      <Stat label={t("equipment.angle")} value={formatNumber(status.positionDeg, 2)} unit="°" />
      {#if status.mechanicalPositionDeg != null}<Stat label={t("equipment.mechanicalAngle")} value={formatNumber(status.mechanicalPositionDeg, 2)} unit="°" />{/if}
    </div>
    {#if moving}
      <Progress label={t("equipment.moving")} fraction={job?.progress.fraction} {...caps.canHalt ? { haltLabel: t("equipment.haltRotator"), onhalt: halt, halting: act.busy("halt"), reason } : {}} />
    {/if}
    {#if caps.canMove || caps.canMoveMechanical || caps.canSync}
      <NumberInput label={t("equipment.targetAngle")} unit="°" bind:value={angle} min={0} max={359.999} invalidText={t("equipment.invalidNumber")} rangeText={t("equipment.angleRange")} {...extra} />
    {/if}
    {#if caps.canMove}
      <Button variant="primary" block disabled={moving || !valid} {...extra} onclick={() => move("/devices/rotator/move")}>{t("equipment.rotate")}</Button>
    {/if}
    {#if caps.canMoveMechanical || caps.canSync || caps.canReverse}
      <details>
        <summary>{t("equipment.more")}</summary>
        <div class="fields">
          {#if caps.canMoveMechanical}<Button checks disabled={moving || !valid} {...extra} onclick={() => move("/devices/rotator/move-mechanical")}>{t("equipment.rotateMechanical")}</Button>{/if}
          {#if caps.canSync}<Button checks disabled={moving || !valid} busy={act.busy("sync")} {...extra} onclick={sync}>{t("equipment.syncAngle")}</Button>{/if}
          {#if caps.canReverse}
            <Switch label={t("equipment.reverseRotation")} checked={status.reversed === true} onLabel={t("equipment.on")} offLabel={t("equipment.off")} busy={act.busy("reverse")} {...extra} onchange={(reversed) => void act.run("reverse", () => unwrap(api.PUT("/devices/rotator/reverse", { body: { reversed } })))} />
          {/if}
        </div>
      </details>
    {/if}
  {:else}
    <p>{t("equipment.waiting")}</p>
  {/if}
  <DeviceSettings kind="rotator" />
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
  .fields {
    display: flex;
    flex-direction: column;
    gap: var(--space-stack);
    padding-top: var(--space-2);
  }
</style>
