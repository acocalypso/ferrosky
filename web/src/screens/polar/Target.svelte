<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /*
   * The pole in the middle, the tolerance as a ring around it, and the measurements that come
   * closer while somebody turns the knobs.
   */
  import { t } from "$core/i18n.svelte";
  import type { View } from "./model";
  import { RINGS, angle, place, radius } from "./target";

  interface Props {
    view: View;
    stale: boolean;
    within: boolean;
  }
  let { view, stale, within }: Props = $props();

  /** Outer ring in units of the drawing. */
  const R = 100;
  const m = $derived(view.good?.m);
  const points = $derived(view.trail.map(place).filter((p) => p !== null));
  const current = $derived(points.at(-1));
  const label = $derived(
    m ? t("polar.target.label", { error: angle(m.totalErrorArcmin), tolerance: angle(m.toleranceArcmin) }) : t("polar.target.empty"),
  );
  const ringName = (arcmin: number) => (arcmin === 60 ? "1°" : `${arcmin}′`);
</script>

<svg class={{ stale, within }} viewBox="-108 -108 216 216" role="img" aria-label={label}>
  {#each RINGS as ring (ring)}
    <circle class="ring" r={radius(ring) * R} />
  {/each}
  <path class="ring" d="M-{R} 0H{R}M0 -{R}V{R}" />
  {#if m}
    <circle class="tolerance" r={Math.max(4, radius(m.toleranceArcmin) * R)} />
  {/if}
  {#each RINGS as ring (ring)}
    <text x={radius(ring) * R * Math.SQRT1_2 + 2} y={radius(ring) * R * Math.SQRT1_2 + 8}>{ringName(ring)}</text>
  {/each}
  {#each points.slice(0, -1) as point, i (i)}
    <circle class="trail" cx={point.x * R} cy={point.y * R} r="2.2" opacity={0.25 + (0.6 * (i + 1)) / points.length} />
  {/each}
  {#if current}
    <circle class="current" cx={current.x * R} cy={current.y * R} r="5" />
  {/if}
</svg>

<style>
  svg {
    display: block;
    width: 100%;
    max-width: min(26rem, 44vh);
    aspect-ratio: 1;
    margin-inline: auto;
  }

  /* An upright phone shows both direction arrows under the target without scrolling. */
  @media (max-width: 559px) and (min-height: 741px) {
    svg {
      max-width: 30vh;
    }
  }

  .ring {
    fill: none;
    stroke: var(--color-line);
    stroke-width: 0.8;
  }

  .tolerance {
    fill: none;
    stroke: var(--color-success);
    stroke-width: 2.5;
  }

  .within .tolerance {
    fill: color-mix(in srgb, var(--color-success) 25%, transparent);
  }

  .trail,
  .current {
    fill: var(--color-accent);
  }

  .current {
    stroke: var(--color-surface);
    stroke-width: 1;
  }

  .stale .trail,
  .stale .current {
    fill: var(--color-ink-muted);
  }

  text {
    fill: var(--color-ink-muted);
    font-size: 8.5px;
  }

  @media (max-width: 559px), (max-height: 500px) {
    text {
      font-size: 14px;
    }
  }
</style>
