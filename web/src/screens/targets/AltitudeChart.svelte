<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* Altitude over the night with twilight, custom horizon, transit and now. */
  import { locale, t } from "$core/i18n.svelte";
  import { chartSpan, clock, hourTicks, shades, type Night, type Sample } from "./logic";

  interface Props {
    curve: readonly Sample[];
    night: Night;
    zone: string | null;
    now: number;
    transit: number | null;
    summary: string;
  }
  let { curve, night, zone, now, transit, summary }: Props = $props();

  let width = $state(320);
  const height = 220;
  const left = 34;
  const right = 6;
  const top = 14;
  const bottom = 22;
  const low = -10;

  const range = $derived(chartSpan(night));
  const inner = $derived(Math.max(10, width - left - right));
  const x = (ms: number) => left + ((ms - range.start) / (range.end - range.start)) * inner;
  const y = (deg: number) => top + ((90 - Math.max(low, deg)) / (90 - low)) * (height - top - bottom);
  const inside = (ms: number) => ms >= range.start && ms <= range.end;
  const line = (value: (s: Sample) => number) =>
    curve.map((s) => `${x(Date.parse(s.at))},${y(value(s))}`).join(" ");
  const step = $derived(inner < 420 ? 3 : 2);
  const shaded = $derived(
    shades(night)
      .map((s) => ({ start: Math.max(s.start, range.start), end: Math.min(s.end, range.end) }))
      .filter((s) => s.end > s.start),
  );
  const flat = $derived(curve.every((s) => s.horizonDeg === 0));
</script>

<figure bind:clientWidth={width}>
  <svg {width} {height} role="img" aria-label={summary}>
    <rect class="sky" x={left} y={top} width={inner} height={height - top - bottom} />
    {#each shaded as s, i (i)}
      <rect class="shade" x={x(s.start)} y={top} width={x(s.end) - x(s.start)} height={height - top - bottom} />
    {/each}
    <rect class="under" x={left} y={y(0)} width={inner} height={y(low) - y(0)} />
    {#each [0, 30, 60, 90] as deg (deg)}
      <line class={deg === 0 ? "zero" : "grid"} x1={left} x2={left + inner} y1={y(deg)} y2={y(deg)} />
      <text x={left - 4} y={y(deg) + 4} text-anchor="end">{deg}°</text>
    {/each}
    {#each hourTicks(range, zone, step) as tick (tick)}
      <line class="grid" x1={x(tick)} x2={x(tick)} y1={top} y2={height - bottom} />
      <text x={x(tick)} y={height - 6} text-anchor="middle">{clock(tick, zone, locale.current)}</text>
    {/each}
    <svg x={left} y={top} width={inner} height={height - top - bottom} viewBox="{left} {top} {inner} {height - top - bottom}">
      {#if !flat}<polyline class="horizon" points={line((s) => s.horizonDeg)} />{/if}
      <polyline class="altitude" points={line((s) => s.altitudeDeg)} />
    </svg>
    {#if transit !== null && inside(transit)}
      <line class="transit" x1={x(transit)} x2={x(transit)} y1={top} y2={height - bottom} />
      <text x={x(transit)} y={top - 3} text-anchor="middle">{t("targets.chart.transitMark")}</text>
    {/if}
    {#if inside(now)}
      <line class="now" x1={x(now)} x2={x(now)} y1={top} y2={height - bottom} />
    {/if}
  </svg>
  <figcaption>
    <span><i class="altitude"></i>{t("targets.chart.altitude")}</span>
    {#if !flat}<span><i class="horizon"></i>{t("targets.chart.horizon")}</span>{/if}
    <span><i class="now"></i>{t("targets.chart.now")}</span>
    <span><i class="shade"></i>{t("targets.chart.night")}</span>
  </figcaption>
</figure>

<style>
  figure {
    min-width: 0;
    margin: 0;
  }
  svg {
    display: block;
    max-width: 100%;
    overflow: hidden;
    font-size: var(--text-caption);
  }
  text {
    fill: var(--color-ink-muted);
  }
  .sky {
    fill: var(--color-raised);
  }
  /* Black darkens in every theme, so deeper twilight reads as darker. */
  rect.shade {
    fill: black;
    opacity: 0.22;
  }
  :global([data-theme="day"]) rect.shade {
    opacity: 0.08;
  }
  .under {
    fill: var(--color-ground);
  }
  .grid {
    stroke: var(--color-line-subtle);
  }
  .zero {
    stroke: var(--color-line);
    stroke-width: 2;
  }
  polyline {
    fill: none;
  }
  polyline.altitude {
    stroke: var(--color-chart-1);
    stroke-width: 3;
  }
  polyline.horizon {
    stroke: var(--color-warning);
    stroke-width: 2;
    stroke-dasharray: 8 4;
  }
  .transit {
    stroke: var(--color-ink-muted);
    stroke-dasharray: 2 3;
  }
  line.now {
    stroke: var(--color-ink);
    stroke-width: 2;
  }
  figcaption {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-1) var(--space-4);
    font-size: var(--text-caption);
  }
  figcaption span {
    display: inline-flex;
    align-items: center;
    gap: var(--space-2);
  }
  i {
    width: 24px;
    border-top: 3px solid var(--color-chart-1);
  }
  i.horizon {
    border-top: 2px dashed var(--color-warning);
  }
  i.now {
    border-top: 2px solid var(--color-ink);
  }
  i.shade {
    height: 12px;
    border: var(--stroke-line) solid var(--color-line);
    background: color-mix(in srgb, black 50%, var(--color-raised));
  }
</style>
