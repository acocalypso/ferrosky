<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import { api, unwrap } from "$core/api";
  import { formatNumber, formatTime } from "$core/format";
  import { locale, t } from "$core/i18n.svelte";
  import { Badge, Button, Card, NumberInput, Segmented, Select, Stat, Switch } from "$ui";
  import { pathOf, type Kind } from "./kinds";
  import { actions, blocked, type CameraState } from "./live.svelte";
  import Progress from "./Progress.svelte";
  import type { Job } from "$core/jobs.svelte";

  interface Props {
    kind: Kind;
    state: CameraState;
    /** Cooling target of the profile. */
    target: number;
    jobs: Job[];
    reload: () => void;
  }
  let { kind, state: device, target, jobs, reload }: Props = $props();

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
  const exposing = $derived(status?.state === "exposing" || status?.state === "reading" || status?.state === "download");
  const readoutReason = $derived(reason ?? (exposing ? t("equipment.exposing") : undefined));

  type Patch = Partial<Record<"gain" | "offset" | "binning" | "readoutMode" | "usbLimit", number>> &
    Partial<Record<"dewHeaterOn" | "coolerOn", boolean>>;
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
    <div class="stats">
      <Stat label={t("equipment.sensorTemperature")} value={status.temperatureC == null ? null : formatNumber(status.temperatureC, 1)} unit="°C" missingText={t("equipment.noValue")} />
      {#if caps.canSetTemperature}
        <Stat label={t("equipment.coolerPower")} value={status.coolerPowerPct == null ? null : formatNumber(status.coolerPowerPct, 0)} unit="%" missingText={t("equipment.noValue")} />
      {/if}
    </div>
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
    {:else}
      <p class="muted">{t("equipment.noCooler")}</p>
    {/if}
    {#if caps.hasDewHeater}
      <Switch label={t("equipment.dewHeater")} checked={status.dewHeaterOn === true} onLabel={t("equipment.on")} offLabel={t("equipment.off")} busy={act.busy("dew")} {...extra} onchange={(on) => patch("dew", { dewHeaterOn: on })} />
    {/if}
    <details>
      <summary>{t("equipment.cameraSettings")}</summary>
      <div class="fields">
        {#if caps.gain.canSet}
          <NumberInput label={t("equipment.gain")} value={status.gain ?? null} min={caps.gain.min} max={caps.gain.max} decimals={0} invalidText={t("equipment.invalidNumber")} rangeText={t("equipment.range", { min: caps.gain.min, max: caps.gain.max })} help={t("equipment.range", { min: caps.gain.min, max: caps.gain.max })} {...extra} onchange={(v) => v !== null && patch("gain", { gain: Math.round(v) })} />
        {/if}
        {#if caps.offset.canSet}
          <NumberInput label={t("equipment.offset")} value={status.offset ?? null} min={caps.offset.min} max={caps.offset.max} decimals={0} invalidText={t("equipment.invalidNumber")} rangeText={t("equipment.range", { min: caps.offset.min, max: caps.offset.max })} help={t("equipment.range", { min: caps.offset.min, max: caps.offset.max })} {...extra} onchange={(v) => v !== null && patch("offset", { offset: Math.round(v) })} />
        {/if}
        {#if caps.usbLimit.canSet}
          <NumberInput label={t("equipment.usbLimit")} value={status.usbLimit ?? null} min={caps.usbLimit.min} max={caps.usbLimit.max} decimals={0} invalidText={t("equipment.invalidNumber")} rangeText={t("equipment.range", { min: caps.usbLimit.min, max: caps.usbLimit.max })} {...extra} onchange={(v) => v !== null && patch("usb", { usbLimit: Math.round(v) })} />
        {/if}
        {#if caps.binningModes.length > 1}
          <Segmented label={t("equipment.binning")} value={String(status.binning)} options={caps.binningModes.map((b) => ({ value: String(b), label: `${b}×${b}` }))} {...readoutReason ? { disabledReason: readoutReason } : {}} onchange={(v) => patch("binning", { binning: Number(v) })} />
        {/if}
        {#if caps.readoutModes.length > 1}
          <Select label={t("equipment.readoutMode")} value={String(status.readoutMode ?? "")} options={caps.readoutModes.map((label, i) => ({ value: String(i), label }))} placeholder={t("equipment.noValue")} closeLabel={t("equipment.close")} emptyText={t("equipment.noValue")} {...readoutReason ? { disabledReason: readoutReason } : {}} onchange={(v) => patch("readout", { readoutMode: Number(v) })} />
        {/if}
      </div>
    </details>
  {:else}
    <p>{t("equipment.waiting")}</p>
  {/if}
</Card>

<style>
  .name,
  .muted {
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
  .fields {
    display: flex;
    flex-direction: column;
    gap: var(--space-stack);
    padding-top: var(--space-2);
  }
</style>
