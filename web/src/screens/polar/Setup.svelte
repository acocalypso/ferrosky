<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* Settings with the defaults of the desktop GUI, and the start that moves the mount. */
  import type { Schemas } from "$core/api";
  import { t } from "$core/i18n.svelte";
  import { Button, Card, NumberInput, Segmented, Switch, confirm } from "$ui";

  interface Props {
    /** Why alignment cannot start now. */
    reason: string | undefined;
    mountReason: string | undefined;
    busy: boolean;
    /** Whether motors turn the axes once the mount has moved. */
    motors: boolean;
    onstart: (request: Schemas["PolarStartRequest"]) => void;
  }
  let { reason, mountReason, busy, motors, onstart }: Props = $props();

  /** Smallest turn from which the pole method finds the axis. */
  const MIN_POLE_TURN = 20;
  type Method = Schemas["PolarMethod"];

  let method = $state<Method>("threePoint");
  let manual = $state(false);
  let slew = $state(false);
  let autoFinish = $state(false);
  let exposure = $state<number | null>(2);
  let step = $state<number | null>(30);
  let tolerance = $state<number | null>(1);
  let confirmations = $state<number | null>(3);
  let altitude = $state<number | null>(45);
  let azimuth = $state<number | null>(0);

  const pole = $derived(method === "pole");
  // With the pole method the user points the camera at the pole.
  const slews = $derived(slew && !pole);
  const moves = $derived(!manual || slews);
  const stepError = $derived.by(() => {
    if (pole) return step !== null && Math.abs(step) < MIN_POLE_TURN ? t("polar.setup.stepSmall") : undefined;
    return step === 0 ? t("polar.setup.stepZero") : undefined;
  });

  function choose(next: string): void {
    method = next as Method;
    step = pole ? 90 : 30;
  }

  async function start(): Promise<void> {
    if (moves) {
      const yes = await confirm({
        title: t("polar.confirm.title"),
        message: t(motors ? "polar.confirm.motors" : "polar.confirm.message"),
        confirmLabel: t("polar.start"),
        cancelLabel: t("guiding.cancel"),
        closeLabel: t("guiding.close"),
      });
      if (!yes) return;
    }
    onstart({
      method,
      manualMode: manual,
      exposureS: exposure ?? 2,
      raStepDeg: step ?? (pole ? 90 : 30),
      toleranceArcmin: tolerance ?? 1,
      autoFinish,
      consecutiveBelowTolerance: confirmations ?? 3,
      ...(slews ? { start: { altitudeDeg: altitude ?? 45, azimuthDeg: azimuth ?? 0 } } : {}),
    });
  }
</script>

<Card title={t("polar.setup.title")}>
  <Segmented
    label={t("polar.setup.method")}
    options={[
      { value: "threePoint", label: t("polar.setup.threePoint") },
      { value: "pole", label: t("polar.setup.pole") },
    ]}
    value={method}
    help={t(pole ? "polar.setup.poleHint" : "polar.setup.threePointHint")}
    onchange={choose}
  />
  <p class="warning">
    {moves ? t(pole ? "polar.setup.movesOnce" : "polar.setup.moves") : t("polar.setup.manualHint")}
  </p>
  <div class="action">
    <Button
      variant="primary"
      icon="play"
      block
      explain
      {busy}
      disabledReason={reason ?? (moves ? mountReason : undefined) ?? stepError}
      onclick={start}
    >
      {t("polar.start")}
    </Button>
  </div>
  <p>{t(pole ? "polar.setup.solver" : "polar.setup.anywhere")}</p>
  <details>
    <summary>{t("polar.setup.settings")}</summary>
    <div class="fields">
      <Switch label={t("polar.setup.manual")} bind:checked={manual} />
      {#if !pole}<Switch label={t("polar.setup.slew")} bind:checked={slew} />{/if}
      {#if slews}
        <NumberInput label={t("polar.setup.altitude")} unit="°" bind:value={altitude} min={0} max={90} invalidText={t("polar.setup.range", { min: 0, max: 90 })} />
        <NumberInput label={t("polar.setup.azimuth")} unit="°" bind:value={azimuth} min={0} max={359.999} invalidText={t("polar.setup.range", { min: 0, max: 359 })} />
      {/if}
      <NumberInput label={t("polar.setup.exposure")} unit="s" bind:value={exposure} min={0.001} invalidText={t("polar.setup.positive")} />
      <NumberInput label={t("polar.setup.step")} unit="°" bind:value={step} min={-90} max={90} error={stepError} invalidText={t("polar.setup.range", { min: -90, max: 90 })} />
      <NumberInput label={t("polar.setup.tolerance")} unit="′" bind:value={tolerance} min={0.01} invalidText={t("polar.setup.positive")} />
      <Switch label={t("polar.setup.autoFinish")} bind:checked={autoFinish} />
      {#if autoFinish}
        <NumberInput label={t("polar.setup.confirmations")} bind:value={confirmations} min={1} decimals={0} invalidText={t("polar.setup.positive")} />
      {/if}
    </div>
  </details>
</Card>

<style>
  .warning {
    font-weight: var(--weight-strong);
    font-size: var(--text-section);
  }

  .action {
    margin-block: var(--space-stack);
    max-width: 24rem;
  }

  .fields {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(min(100%, 14rem), 1fr));
    gap: var(--space-section);
    align-items: start;
  }
</style>
