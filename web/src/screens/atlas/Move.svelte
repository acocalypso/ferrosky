<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* Slew and centre. Without a mount there is nothing to show; a blocked button says why. */
  import { t } from "$core/i18n.svelte";
  import { Button } from "$ui";
  import { moveMount } from "../targets/actions";
  import { horizonAt, slewRefusal, type HorizonPoint, type Position } from "../targets/logic";
  import type { mountReadiness } from "../targets/readiness.svelte";
  import type { Sky } from "./sky.svelte";

  interface Props {
    sky: Sky;
    ready: ReturnType<typeof mountReadiness>;
    horizon: readonly HorizonPoint[];
    goal: Position & { name: string };
  }
  let { sky, ready, horizon, goal }: Props = $props();

  function refusal(): string | null {
    // The mount goes where the sky is now, whatever time the map shows.
    const { altitudeDeg, azimuthDeg } = sky.horizontal(goal, sky.live());
    return slewRefusal({ ...ready.state, level: { altitudeDeg, horizonDeg: horizonAt(horizon, azimuthDeg) } });
  }
  const slewReason = $derived.by(() => {
    void sky.time;
    if (sky.preview) return t("atlas.previewBlocks");
    const why = refusal();
    return why ? t(`targets.why.${why}`) : undefined;
  });
  const centerReason = $derived(slewReason ?? ready.centerReason);

  function move(kind: "slew" | "center") {
    const near = sky.sunDistance(goal);
    void moveMount(kind, goal, refusal, undefined, near !== null && near < 15 ? t("atlas.nearSun") : "");
  }
</script>

{#if ready.state.connected}
  <div class="actions">
    <Button variant="primary" icon="target" {...centerReason ? { disabledReason: centerReason } : {}} onclick={() => move("center")}>{t("targets.action.center")}</Button>
    <Button icon="mount" {...slewReason ? { disabledReason: slewReason } : {}} onclick={() => move("slew")}>{t("targets.action.slew")}</Button>
  </div>
  {#if centerReason}<p class="why">{centerReason}</p>{/if}
{/if}

<style>
  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-2);
  }
  .actions > :global(.fs-btn) {
    flex: 1 1 8rem;
  }
  .why {
    font-size: var(--text-caption);
  }
</style>
