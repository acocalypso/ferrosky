<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<!-- The tilt of an alt-azimuth mount: measure it, level the mount, or let Ferrosky correct it. -->
<script lang="ts">
  import { untrack } from "svelte";
  import { api, unwrap, type Schemas } from "$core/api";
  import { formatNumber } from "$core/format";
  import { t } from "$core/i18n.svelte";
  import { Button, NumberInput, Switch, confirm } from "$ui";
  import type { Actions } from "./live.svelte";
  import { side, spanTooSmall, LEAST_SPAN_DEG, LEVEL_DEG } from "./tilt";

  interface Props {
    act: Actions;
    /** Where the mount points, degrees. */
    azimuth: number | null | undefined;
    /** Why the mount must not move now. */
    reason: string | undefined;
  }
  let { act, azimuth, reason }: Props = $props();

  let tilt = $state.raw<Schemas["MountTiltState"] | null>(null);
  async function load() {
    // An older daemon has no such route: then there is nothing to show.
    tilt = await unwrap(api.GET("/devices/mount/tilt")).catch(() => null);
  }
  $effect(() => {
    void load();
    const timer = setInterval(() => void load(), 2000);
    return () => clearInterval(timer);
  });

  const start = untrack(() => Math.round(((azimuth ?? 180) + 300) % 360));
  let from = $state<number | null>(start);
  let to = $state<number | null>((start + 120) % 360);
  let exposure = $state<number | null>(2);
  const narrow = $derived(from !== null && to !== null && spanTooSmall(from, to));
  const empty = $derived(from === null || to === null || exposure === null);
  const extra = $derived(reason ? { disabledReason: reason } : {});
  const measured = $derived(tilt?.measured);
  const drift = $derived(formatNumber(tilt?.driftArcsecPerS ?? 0, 2));

  async function measure() {
    if (from === null || to === null || exposure === null) return;
    const body = { capture: { exposureS: exposure }, azimuthFromDeg: from, azimuthToDeg: to };
    const ok = await confirm({
      title: t("equipment.tiltQuestion"),
      message: t("equipment.tiltDetail", { from: formatNumber(from, 0), to: formatNumber(to, 0) }),
      confirmLabel: t("equipment.tiltStart"),
      cancelLabel: t("equipment.keepPosition"),
      closeLabel: t("equipment.close"),
    });
    if (ok) act.job("tilt", () => unwrap(api.POST("/observatory/mount-tilt", { body })));
  }
  function compensate(on: boolean) {
    void act.run("tiltSwitch", async () => {
      tilt = await unwrap(api.PUT("/devices/mount/tilt", { body: { compensate: on } }));
    });
  }
</script>

{#if tilt?.applies}
  <section aria-label={t("equipment.tilt")}>
    <h3>{t("equipment.tilt")}</h3>
    {#if measured}
      {const lean = $derived(formatNumber(measured.leanDeg, 2))}
      {const error = $derived(formatNumber(Math.max(measured.uncertaintyDeg, 0.01), 2))}
      {const low = $derived(t(`equipment.tilt${side(measured.lowSideAzimuthDeg)}`))}
      {#if measured.leanDeg < LEVEL_DEG}
        <p>{t("equipment.tiltNone", { lean, error })}</p>
      {:else}
        <p>{t("equipment.tiltResult", { lean, error, side: low, azimuth: formatNumber(measured.lowSideAzimuthDeg, 0) })}</p>
        <p>{t("equipment.tiltLevel", { side: low })}</p>
      {/if}
      <Switch label={t("equipment.tiltCompensate")} checked={tilt.compensate} busy={act.busy("tiltSwitch")} {...extra} onchange={compensate} />
      {#if tilt.compensate}
        <p role="status">
          {#if tilt.tracking === "rate" || tilt.tracking === "pulses"}{t("equipment.tiltCorrects", { drift })}
          {:else if tilt.tracking === "gotoOnly"}{t("equipment.tiltGotoOnly", { drift })}
          {:else if tilt.tracking === "tooFast"}{t("equipment.tiltTooFast", { drift })}
          {:else if tilt.tracking === "guiding"}{t("equipment.tiltGuiding")}
          {:else}{t("equipment.tiltWaiting")}{/if}
        </p>
      {/if}
    {:else}
      <p>{t("equipment.tiltIntro")}</p>
    {/if}
    <div class="fields">
      <NumberInput label={t("equipment.tiltFrom")} unit="°" bind:value={from} min={0} max={360} help={t("equipment.tiltRangeHelp")} invalidText={t("equipment.invalidNumber")} rangeText={t("equipment.range", { min: 0, max: 360 })} {...extra} />
      <NumberInput label={t("equipment.tiltTo")} unit="°" bind:value={to} min={0} max={360} invalidText={t("equipment.invalidNumber")} rangeText={t("equipment.range", { min: 0, max: 360 })} {...extra} />
      <NumberInput label={t("equipment.tiltExposure")} unit="s" bind:value={exposure} min={0.1} max={60} invalidText={t("equipment.invalidNumber")} rangeText={t("equipment.range", { min: formatNumber(0.1, 1), max: 60 })} {...extra} />
    </div>
    <Button
      busy={act.busy("tilt")}
      checks
      {...reason ? extra : empty ? { disabledReason: t("core.error.value-required") } : narrow ? { disabledReason: t("core.error.mount-tilt-range", { min: LEAST_SPAN_DEG }) } : {}}
      onclick={() => void measure()}>{t(measured ? "equipment.tiltAgain" : "equipment.tiltMeasure")}</Button
    >
  </section>
{/if}

<style>
  section {
    display: flex;
    flex-direction: column;
    gap: var(--space-2);
  }
  .fields {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(min(100%, 11.5rem), 1fr));
    gap: var(--space-3);
    align-items: start;
  }
</style>
