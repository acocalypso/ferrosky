<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* The settings a user may need; the rest goes back as the daemon sent it. */
  import { formatNumber } from "$core/format";
  import { t } from "$core/i18n.svelte";
  import { Button, NumberInput, Switch, confirm } from "$ui";
  import { AXES, needsCapConfirm, same, type Adjuster, type Settings } from "./adjuster";

  interface Props {
    dto: Adjuster;
    settings: Settings;
    /** Why nothing can be saved now. */
    reason: string | undefined;
    busy: boolean;
    /** Resolves `true` when the daemon took them. */
    onsave: (settings: Settings, confirmMoveCap: boolean) => Promise<boolean>;
  }
  let { dto, settings, reason, busy, onsave }: Props = $props();

  /** Only set while it differs from what is in force. */
  let draft = $state.raw<Settings | null>(null);
  const current = $derived(draft ?? settings);
  const changed = $derived(draft !== null && !same(draft, settings));
  const mlastro = $derived(dto.kind === "mlastroRpa");
  const aapa = $derived(dto.kind === "aapa");

  function edit(change: (next: Settings) => void): void {
    const next = JSON.parse(JSON.stringify(current)) as Settings;
    change(next);
    draft = same(next, settings) ? null : next;
  }

  const range = (min: number, max: number) =>
    t("polar.setup.range", { min: formatNumber(min), max: formatNumber(max) });

  async function save(): Promise<void> {
    const next = draft;
    if (!next) return;
    const large = needsCapConfirm(dto, next);
    if (large) {
      const yes = await confirm({
        title: t("polar.adjuster.capTitle"),
        message: t("polar.adjuster.capQuestion", { arcmin: formatNumber(next.oapa?.moveCapArcmin, 0) }),
        confirmLabel: t("polar.adjuster.capConfirm"),
        cancelLabel: t("guiding.cancel"),
        closeLabel: t("guiding.close"),
      });
      if (!yes) return;
    }
    if (await onsave(next, large)) draft = null;
  }
</script>

{#snippet field(
  label: string,
  value: number,
  min: number,
  max: number,
  set: (next: Settings, value: number) => void,
  unit?: string,
  whole?: boolean,
)}
  <NumberInput
    {label}
    {value}
    {min}
    {max}
    required
    {...unit ? { unit } : {}}
    {...whole ? { decimals: 0 } : {}}
    invalidText={range(min, max)}
    onchange={(v) => {
      if (v !== null) edit((next) => set(next, whole ? Math.round(v) : v));
    }}
  />
{/snippet}

<details>
  <summary>{t("polar.adjuster.settings")}</summary>
  <div class="body">
    {#each AXES as axis (axis)}
      <fieldset>
        <legend>{t(`polar.adjust.${axis}`)}</legend>
        <div class="fields">
          <!-- One speed for both axes on MLAstro. -->
          {#if !(mlastro && axis === "altitude")}
            {@render field(
              t("polar.adjuster.speed"),
              current[axis].speed,
              dto.capabilities?.speedMin ?? 1,
              dto.capabilities?.speedMax ?? 100,
              (s, v) => (s[axis].speed = v),
              undefined,
              true,
            )}
          {/if}
          {#if !mlastro && !aapa}
            {@render field(t("polar.adjuster.steps"), current[axis].stepsPerUnit, 1, 100000, (s, v) => (s[axis].stepsPerUnit = v))}
          {/if}
          {#if !mlastro && (axis === "azimuth" || dto.capabilities?.altitudeBacklash)}
            {@render field(t("polar.adjuster.backlash"), current[axis].backlash ?? 0, 0, 90, (s, v) => (s[axis].backlash = v), "′")}
          {/if}
          {#if aapa && current.aapa?.[axis]}
            {@render field(t("polar.adjuster.gear"), current.aapa[axis]!.gear!.ratio, 0.01, 100000, (s, v) => (s.aapa![axis]!.gear!.ratio = v), ": 1")}
            {@render field(
              t("polar.adjuster.motorSteps"),
              current.aapa[axis]!.gear!.motorSteps,
              1,
              10000,
              (s, v) => (s.aapa![axis]!.gear!.motorSteps = v),
              undefined,
              true,
            )}
          {/if}
        </div>
        <Switch
          label={t("polar.adjuster.reversed")}
          bind:checked={() => current[axis].reversed ?? false, (v) => edit((s) => (s[axis].reversed = v))}
        />
      </fieldset>
    {/each}
    <div class="fields">
      {@render field(t("polar.adjuster.settle"), current.settleS, 0, 60, (s, v) => (s.settleS = v), "s")}
      {#if dto.kind === "oapa" && current.oapa}
        {@render field(t("polar.adjuster.cap"), current.oapa.moveCapArcmin!, 1, 300, (s, v) => (s.oapa!.moveCapArcmin = v), "′")}
      {:else if aapa && current.aapa}
        {@render field(t("polar.adjuster.cap"), current.aapa.maxCorrectionArcmin!, 0.1, 120, (s, v) => (s.aapa!.maxCorrectionArcmin = v), "′")}
      {:else if mlastro && current.mlastro}
        {@render field(t("polar.adjuster.cap"), current.mlastro.maxStepArcmin!, 1, 600, (s, v) => (s.mlastro!.maxStepArcmin = v), "′")}
        {@render field(t("polar.adjuster.fraction"), Math.round(current.mlastro.fraction! * 1000) / 10, 5, 100, (s, v) => (s.mlastro!.fraction = v / 100), "%")}
      {/if}
    </div>
    {#if mlastro && current.mlastro}
      <Switch
        label={t("polar.adjuster.autoReverse")}
        bind:checked={() => current.mlastro?.autoReverse ?? false, (v) => edit((s) => (s.mlastro!.autoReverse = v))}
      />
    {/if}
    {#if changed}
      <div class="row">
        <Button variant="primary" explain {busy} disabledReason={reason} onclick={save}>
          {t("polar.adjuster.save")}
        </Button>
        <Button onclick={() => (draft = null)}>{t("polar.adjuster.discard")}</Button>
      </div>
    {/if}
  </div>
</details>

<style>
  .body,
  fieldset {
    display: flex;
    flex-direction: column;
    gap: var(--space-stack);
    min-width: 0;
  }

  fieldset {
    border: 0;
  }

  legend {
    font-weight: var(--weight-strong);
    margin-bottom: var(--space-1);
  }

  .fields {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(min(100%, 14rem), 1fr));
    gap: var(--space-section);
    align-items: start;
  }

  .row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-inline);
  }
</style>
