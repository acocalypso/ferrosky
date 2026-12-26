<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* Learn once what a turn of each adjustment knob does; then the readout names the turns. */
  import { api, unwrap } from "$core/api";
  import { formatNumber } from "$core/format";
  import { t } from "$core/i18n.svelte";
  import { session } from "$core/session.svelte";
  import { Button, NumberInput, Segmented } from "$ui";
  import { actions } from "../guiding/act.svelte";
  import { knobPatch, learn, type Axis } from "./knobs";
  import type { Stale, View } from "./model";

  let { view, stale }: { view: View; stale: Stale | null } = $props();

  const act = actions();
  let axis = $state<Axis>("azimuth");
  let turns = $state<number | null>(1);
  /** The error before the turn. */
  let before = $state<number | null>(null);
  /** The sample at which the user had turned; the one after it may still be blurred. */
  let turnedAt = $state<number | null>(null);
  let answer = $state("");

  const m = $derived(view.good?.m);
  const error = $derived(axis === "azimuth" ? m?.azimuthErrorArcmin : m?.altitudeErrorArcmin);
  const reason = $derived(
    !session.can("admin") ? t("polar.knobs.needAdmin") : stale || error == null ? t("polar.knobs.needMeasurement") : undefined,
  );
  const amount = $derived(formatNumber(turns ?? 1, 2));

  function begin(): void {
    before = error ?? null;
    turnedAt = null;
    answer = "";
  }
  function cancel(): void {
    before = turnedAt = null;
  }
  $effect(() => {
    if (turnedAt === null || before === null || !m || error == null || stale || m.sampleIndex < turnedAt + 2) return;
    const knob = learn(axis, before, error, turns ?? 1, m.northern);
    const of = axis;
    cancel();
    if (!knob) {
      answer = t("polar.knobs.tooLittle");
      return;
    }
    void act.run("save", async () => {
      const profile = await unwrap(api.GET("/profiles/active"));
      await unwrap(
        api.PATCH("/profiles/{id}/settings", {
          params: { path: { id: profile.id } },
          body: knobPatch(of, knob) as never,
          headers: { "Content-Type": "application/merge-patch+json" },
        }),
      );
      answer = t("polar.knobs.learned", { knob: t(`polar.knobs.${of}`), arcmin: formatNumber(knob.arcminPerTurn, 1) });
    });
  });
</script>

<div class="knobs">
  <p>{t("polar.knobs.intro")}</p>
  {#if before === null}
    <Segmented
      label={t("polar.knobs.which")}
      bind:value={axis}
      options={[
        { value: "azimuth", label: t("polar.knobs.azimuth") },
        { value: "altitude", label: t("polar.knobs.altitude") },
      ]}
    />
    <NumberInput label={t("polar.knobs.turns")} bind:value={turns} min={0.1} max={20} invalidText={t("polar.setup.range", { min: 0.1, max: 20 })} />
    <Button explain busy={act.busy("save")} disabledReason={reason} onclick={begin}>{t("polar.knobs.begin")}</Button>
  {:else if turnedAt === null}
    <p class="now" role="status">{t("polar.knobs.turnNow", { knob: t(`polar.knobs.${axis}`), turns: amount })}</p>
    <div class="row">
      <Button variant="primary" disabledReason={m ? undefined : reason} onclick={() => (turnedAt = m?.sampleIndex ?? null)}>{t("polar.knobs.done")}</Button>
      <Button onclick={cancel}>{t("guiding.cancel")}</Button>
    </div>
  {:else}
    <p class="now" role="status">{t("polar.knobs.measuring")}</p>
    <div class="row"><Button onclick={cancel}>{t("guiding.cancel")}</Button></div>
  {/if}
  {#if answer}<p role="status">{answer}</p>{/if}
</div>

<style>
  .knobs {
    display: grid;
    gap: var(--space-stack);
    max-width: 32rem;
    padding-block: var(--space-2);
  }

  .now {
    font-size: var(--text-title);
    font-weight: var(--weight-strong);
  }

  .row {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-inline);
  }
</style>
