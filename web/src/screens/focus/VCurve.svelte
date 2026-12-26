<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import { formatNumber } from "$core/format";
  import { t } from "$core/i18n.svelte";
  import { plot, type Run } from "./run";

  let { run }: { run: Run | null } = $props();

  let width = $state(0);
  const height = $derived(Math.min(400, Math.max(240, Math.round(width / 2))));
  const scale = $derived(run && width > 0 ? plot(run, width, height) : null);
  const summary = $derived(
    run && run.points.length > 0
      ? t("focus.curve.summary", { count: run.points.length, best: formatNumber(run.fit?.position, 0) })
      : t("focus.curve.empty"),
  );
</script>

<figure bind:clientWidth={width}>
  <svg width="100%" {height} role="img" aria-label={summary}>
    {#if scale && run}
      {#each scale.values as value (value)}
        <line class="grid" x1="44" x2={width - 12} y1={scale.y(value)} y2={scale.y(value)} />
        <text x="38" y={scale.y(value) + 4} text-anchor="end">{formatNumber(value, 1)}</text>
      {/each}
      {#each scale.positions as position, i (i)}
        <text x={scale.x(position)} y={height - 6} text-anchor={i === 0 ? "start" : "end"}>{Math.round(position)}</text>
      {/each}
      {#if run.curve.length > 1}
        <polyline class="curve" points={run.curve.map(([p, v]) => `${scale.x(p)},${scale.y(v)}`).join(" ")} />
      {/if}
      {#each run.points as p, i (i)}
        <circle cx={scale.x(p.position)} cy={scale.y(p.value)} r="5" />
      {/each}
      {#if run.fit}
        <line class="best" x1={scale.x(run.fit.position)} x2={scale.x(run.fit.position)} y1="8" y2={height - 24} />
        <text class="bestLabel" x={scale.x(run.fit.position)} y="18" text-anchor="middle">
          {Math.round(run.fit.position)}
        </text>
      {/if}
    {:else}
      <text x="50%" y="50%" text-anchor="middle">{t("focus.curve.empty")}</text>
    {/if}
  </svg>
</figure>

<style>
  figure {
    min-width: 0;
    background: var(--color-viewport);
  }

  svg {
    display: block;
  }

  text {
    fill: var(--color-ink-muted);
    font-size: 12px;
  }

  .grid {
    stroke: var(--color-line-subtle);
  }

  .curve {
    fill: none;
    stroke: var(--color-chart-2);
    stroke-width: 2;
  }

  circle {
    fill: var(--color-chart-1);
  }

  .best {
    stroke: var(--color-ink);
    stroke-width: 2;
    stroke-dasharray: 6 4;
  }

  .bestLabel {
    fill: var(--color-ink);
    font-weight: 600;
    paint-order: stroke;
    stroke: var(--color-viewport);
    stroke-width: 4;
  }
</style>
