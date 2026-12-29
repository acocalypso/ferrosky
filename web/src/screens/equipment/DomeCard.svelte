<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import { api, unwrap } from "$core/api";
  import { formatNumber } from "$core/format";
  import { t } from "$core/i18n.svelte";
  import type { Job } from "$core/jobs.svelte";
  import { Badge, Button, Card, NumberInput, Stat, Switch, confirm } from "$ui";
  import { actions, blocked, type DomeState } from "./live.svelte";
  import Progress from "./Progress.svelte";
  import DeviceSettings from "./DeviceSettings.svelte";

  interface Props {
    state: DomeState;
    jobs: Job[];
    reload: () => void;
  }
  let { state: device, jobs, reload }: Props = $props();

  const act = actions(() => reload());
  const caps = $derived(device.capabilities);
  const status = $derived(device.status);
  const reason = $derived(blocked());
  const extra = $derived(reason ? { disabledReason: reason } : {});
  const job = $derived(jobs.find((j) => j.resources.includes("dome")));
  const shutter = $derived(status?.shutter ?? null);
  const moving = $derived(Boolean(status?.slewing || job || shutter === "opening" || shutter === "closing"));
  /* A job of its own, so a page that watches the jobs sees it end at once. */
  const following = $derived(jobs.some((j) => j.kind === "dome.follow"));
  const slewExtra = $derived(!reason && following ? { disabledReason: t("equipment.followHoldsAzimuth") } : extra);
  let azimuth = $state<number | null>(null);
  const valid = $derived(azimuth !== null && azimuth >= 0 && azimuth < 360);

  async function ask(title: string, message: string, label: string) {
    return confirm({ title, message, confirmLabel: label, cancelLabel: t("equipment.keepPosition"), closeLabel: t("equipment.close") });
  }
  async function open() {
    if (await ask(t("equipment.openShutterQuestion"), t("equipment.openShutterDetail"), t("equipment.openShutter")))
      act.job("open", () => unwrap(api.POST("/devices/dome/shutter/open")));
  }
  async function close() {
    if (await ask(t("equipment.closeShutterQuestion"), t("equipment.closeShutterDetail"), t("equipment.closeShutter")))
      act.job("close", () => unwrap(api.POST("/devices/dome/shutter/close")));
  }
  async function park() {
    if (await ask(t("equipment.parkDomeQuestion"), t("equipment.parkDomeDetail"), t("equipment.park")))
      act.job("park", () => unwrap(api.POST("/devices/dome/park")));
  }
  async function home() {
    if (await ask(t("equipment.homeDomeQuestion"), t("equipment.homeDomeDetail"), t("equipment.home")))
      act.job("home", () => unwrap(api.POST("/devices/dome/home")));
  }
  const slew = () => {
    const azimuthDeg = azimuth;
    if (azimuthDeg !== null) act.job("slew", () => unwrap(api.POST("/devices/dome/slew", { body: { azimuthDeg } })));
  };
  const sync = () => {
    const azimuthDeg = azimuth;
    if (azimuthDeg !== null) void act.run("sync", () => unwrap(api.POST("/devices/dome/sync", { body: { azimuthDeg } })));
  };
  const follow = (enabled: boolean) =>
    void act.run("follow", () => unwrap(api.PUT("/devices/dome/following", { body: { enabled } })));
  const stop = () => void act.run("stop", () => unwrap(api.POST("/devices/dome/stop")));
</script>

<Card title={t("equipment.kind.dome")}>
  <p class="name">{device.device?.displayName}</p>
  {#if status && caps}
    <div class="stats">
      <Stat label={t("equipment.az")} value={status.azimuthDeg == null ? null : formatNumber(status.azimuthDeg, 1)} unit="°" missingText={t("equipment.noValue")} />
      <Stat label={t("equipment.shutter")} value={shutter ? t(`equipment.shutterState.${shutter}`) : null} missingText={t("equipment.noValue")} />
    </div>
    <div class="badges">
      {#if status.atPark}<Badge label={t("equipment.parked")} />{/if}
      {#if status.atHome}<Badge label={t("equipment.atHome")} />{/if}
    </div>
    {#if moving}
      <Progress label={t("equipment.moving")} fraction={job?.progress.fraction} {...caps.canHalt ? { haltLabel: t("equipment.stopDome"), onhalt: stop, halting: act.busy("stop"), reason } : {}} />
    {:else if caps.canHalt}
      <Button variant="danger" icon="stop" block busy={act.busy("stop")} {...extra} onclick={stop}>{t("equipment.stopDome")}</Button>
    {/if}
    {#if caps.canSlew}
      <Switch label={t("equipment.followMount")} help={t("equipment.followMountHelp")} bind:checked={() => following, follow} busy={act.busy("follow")} {...extra} />
    {/if}
    <div class="row">
      {#if caps.canSetShutter}
        <Button disabled={moving || shutter === "open"} {...extra} onclick={open}>{t("equipment.openShutter")}</Button>
        <Button disabled={moving || shutter === "closed"} {...extra} onclick={close}>{t("equipment.closeShutter")}</Button>
      {/if}
      {#if caps.canPark}<Button icon="park" disabled={moving} {...extra} onclick={park}>{t("equipment.park")}</Button>{/if}
      {#if caps.canFindHome}<Button icon="home" disabled={moving} {...extra} onclick={home}>{t("equipment.home")}</Button>{/if}
    </div>
    {#if caps.canSlew || caps.canSync}
      <details>
        <summary>{t("equipment.azimuthControls")}</summary>
        <div class="fields">
          <NumberInput label={t("equipment.targetAzimuth")} unit="°" bind:value={azimuth} min={0} max={359.999} invalidText={t("equipment.invalidNumber")} rangeText={t("equipment.angleRange")} {...extra} />
          {#if caps.canSlew}<Button variant="primary" disabled={moving || !valid} {...slewExtra} onclick={slew}>{t("equipment.slewDome")}</Button>{/if}
          {#if caps.canSync}<Button checks disabled={moving || !valid} busy={act.busy("sync")} {...extra} onclick={sync}>{t("equipment.syncAzimuth")}</Button>{/if}
        </div>
      </details>
    {/if}
  {:else}
    <p>{t("equipment.waiting")}</p>
  {/if}
  <DeviceSettings kind="dome" />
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
  .badges,
  .row {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-2);
  }
  .row > :global(.fs-btn) {
    flex: 1 1 8rem;
  }
  .fields {
    display: flex;
    flex-direction: column;
    gap: var(--space-stack);
    padding-top: var(--space-2);
  }
</style>
