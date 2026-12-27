<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import { api, unwrap } from "$core/api";
  import { formatNumber, formatTime } from "$core/format";
  import { locale, t } from "$core/i18n.svelte";
  import { Badge, Button, Card, NumberInput, Stat, Switch } from "$ui";
  import { pathOf, type Kind } from "./kinds";
  import { actions, blocked, type CameraState } from "./live.svelte";
  import CameraFacts from "./CameraFacts.svelte";
  import DeviceSettings from "./DeviceSettings.svelte";
  import Progress from "./Progress.svelte";
  import type { Job } from "$core/jobs.svelte";

  interface Props {
    thermalOnly?: boolean;
    kind: Kind;
    state: CameraState;
    /** Cooling target of the profile. */
    target: number;
    jobs: Job[];
    reload: () => void;
  }
  let { thermalOnly = false, kind, state: device, target, jobs, reload }: Props = $props();

  const act = actions(() => reload());
  const caps = $derived(device.capabilities);
  const status = $derived(device.status);
  const reason = $derived(blocked());
  const extra = $derived(reason ? { disabledReason: reason } : {});
  const path = $derived(pathOf(kind) as "camera" | "guide-camera");

  let wanted = $state<number | null>(null);
  const goal = $derived(wanted ?? status?.targetTemperatureC ?? target);

  const ramp = $derived(status?.temperatureRamp);
  const rampJob = $derived(
    jobs.find(
      (j) => (j.kind === "camera.cooling" || j.kind === "camera.warming") && j.resources.includes(`${kind}Cooler`),
    ),
  );

  type Patch = { usbLimit?: number; dewHeaterOn?: boolean; coolerOn?: boolean };
  function patch(key: string, body: Patch) {
    void act.run(key, () => unwrap(api.PATCH(`/devices/${path}/config`, { body })));
  }

  function cool() {
    act.job("cool", () => unwrap(api.POST(`/devices/${path}/cooling`, { body: { targetC: goal } })));
  }
  function warm() {
    act.job("warm", () => unwrap(api.POST(`/devices/${path}/warming`, { body: {} })));
  }
  function cancelRamp() {
    const id = rampJob?.id;
    if (id) void act.run("cancel", () => unwrap(api.DELETE("/jobs/{id}", { params: { path: { id } } })));
  }
</script>

<Card title={t(`equipment.kind.${kind}`)}>
  <p class="name">{device.device?.displayName}</p>
  {#if status && caps}
    {#if status.temperatureC != null || caps.canSetTemperature}
    <div class="stats">
      <Stat label={t("equipment.sensorTemperature")} value={status.temperatureC == null ? null : formatNumber(status.temperatureC, 1)} unit="°C" missingText={t("equipment.noValue")} />
      {#if caps.canSetTemperature}
        <Stat label={t("equipment.coolerPower")} value={status.coolerPowerPct == null ? null : formatNumber(status.coolerPowerPct, 0)} unit="%" missingText={t("equipment.noValue")} />
      {/if}
    </div>
    {/if}
    <div class="badges">
      <Badge label={t(`equipment.cameraState.${status.state}`)} tone={status.state === "error" ? "danger" : "neutral"} />
      {#if caps.canSetTemperature}
        <Badge
          label={t(status.coolerOn ? (status.atTargetTemperature ? "equipment.atTarget" : "equipment.coolerOn") : "equipment.coolerOff")}
          tone={status.atTargetTemperature && status.coolerOn ? "success" : "neutral"}
        />
      {/if}
    </div>
    {#if caps.canSetTemperature}
      {#if ramp?.active}
        <Progress
          label={ramp.targetC == null ? t("equipment.ramp") : t("equipment.rampTo", { target: formatNumber(ramp.targetC, 1), time: formatTime(ramp.endsAt) })}
          {...rampJob ? { fraction: rampJob.progress.fraction, haltLabel: t("equipment.cancelRamp"), onhalt: cancelRamp, halting: act.busy("cancel"), reason } : {}}
        />
      {/if}
      <NumberInput label={t("equipment.coolingTarget")} unit="°C" decimals={1} decimalSeparator={locale.current === "de" ? "," : "."} bind:value={() => goal, (v) => (wanted = v)} min={-60} max={40} invalidText={t("equipment.invalidNumber")} rangeText={t("equipment.range", { min: -60, max: 40 })} {...extra} />
      <div class="row">
        <Button variant="primary" busy={act.busy("cool")} {...extra} onclick={cool}>{t("equipment.cool")}</Button>
        <Button busy={act.busy("warm")} {...extra} onclick={warm}>{t("equipment.warm")}</Button>
        {#if status.coolerOn}
          <Button busy={act.busy("coolerOff")} {...extra} onclick={() => patch("coolerOff", { coolerOn: false })}>{t("equipment.coolerSwitchOff")}</Button>
        {/if}
      </div>
    {/if}
    {#if caps.hasDewHeater}
      <Switch label={t("equipment.dewHeater")} checked={status.dewHeaterOn === true} onLabel={t("equipment.on")} offLabel={t("equipment.off")} busy={act.busy("dew")} {...extra} onchange={(on) => patch("dew", { dewHeaterOn: on })} />
    {/if}
    {#if !thermalOnly}<CameraFacts {caps} {status} />{/if}
    {#if !thermalOnly && caps.usbLimit.canSet}
      {const range = $derived(t("equipment.range", { min: caps.usbLimit.min, max: caps.usbLimit.max }))}
      <NumberInput label={t("equipment.usbLimit")} value={status.usbLimit ?? null} min={caps.usbLimit.min} max={caps.usbLimit.max} decimals={0} invalidText={t("equipment.invalidNumber")} rangeText={range} help={range} {...extra} onchange={(v) => v !== null && patch("usb", { usbLimit: Math.round(v) })} />
    {/if}
  {:else}
    <p>{t("equipment.waiting")}</p>
  {/if}
  {#if !thermalOnly}<DeviceSettings {kind} camera={caps ?? undefined} />{/if}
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
    flex: 1 1 10rem;
  }
</style>
