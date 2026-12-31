<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* Altitude of a target and the Moon during the night, the time of the exposures shaded. */
  import type { Schemas } from "$core/api";
  import { formatNumber } from "$core/format";
  import { locale, t } from "$core/i18n.svelte";
  import { clock, hourTicks } from "../targets/logic";
  import { risen, type Curve } from "./nightplan";
  import { curves } from "./reports";

  let { target, zone }: { target: Schemas["NightTarget"]; zone: string | null } = $props();

  const LEFT = 34;
  const RIGHT = 8;
  const TOP = 8;
  const SKY = 160;
  const FLOOR = TOP + SKY;
  let width = $state(320);

  const both = $derived(curves(target.altitude));
  const range = $derived({ start: both.target[0]![0], end: both.target.at(-1)![0] });
  const inner = $derived(Math.max(10, width - LEFT - RIGHT));
  const x = (ms: number) =>
    LEFT + Math.min(1, Math.max(0, (ms - range.start) / Math.max(1, range.end - range.start))) * inner;
  const y = (deg: number) => FLOOR - (Math.min(90, Math.max(0, deg)) / 90) * SKY;
  const points = (part: Curve) => part.map(([ms, deg]) => `${x(ms)},${y(deg)}`).join(" ");
  const time = (ms: number) => clock(ms, zone, locale.current);
  const step = $derived([1, 2, 3, 6].find((s) => ((inner * 3_600_000) / (range.end - range.start)) * s > 48) ?? 12);

  const taken = $derived([Date.parse(target.firstAt), Date.parse(target.lastAt)] as const);
  const moon = $derived(risen(both.moon, range));
  const peak = $derived(both.target.reduce((a, b) => (b[1] > a[1] ? b : a)));
</script>

<figure bind:clientWidth={width}>
  <svg {width} height={FLOOR + 22} aria-hidden="true">
    <rect class="sky" x={LEFT} y={TOP} width={inner} height={SKY} />
    <rect class="taken" x={x(taken[0])} y={TOP} width={Math.max(1, x(taken[1]) - x(taken[0]))} height={SKY} />
    {#each hourTicks(range, zone, step) as tick (tick)}
      <line x1={x(tick)} x2={x(tick)} y1={TOP} y2={FLOOR + 4} />
      <text x={Math.min(x(tick), width - 18)} y={FLOOR + 18} text-anchor="middle">{time(tick)}</text>
    {/each}
    {#each [0, 30, 60, 90] as deg (deg)}
      <line x1={LEFT} x2={LEFT + inner} y1={y(deg)} y2={y(deg)} />
      <text x={LEFT - 4} y={y(deg) + 4} text-anchor="end">{deg}°</text>
    {/each}
    {#each moon as part, i (i)}<polyline class="moon" points={points(part)} />{/each}
    {#each risen(both.target, range) as part, i (i)}<polyline points={points(part)} />{/each}
  </svg>
  <figcaption>
    {t(moon.length > 0 ? "sequence.reports.altitudeMoon" : "sequence.reports.altitude")}
    {t("sequence.reports.peak", { altitude: formatNumber(peak[1], 0), time: time(peak[0]) })}
  </figcaption>
</figure>

<style>
  figure {
    min-width: 0;
  }

  svg {
    display: block;
  }

  .sky {
    fill: var(--color-viewport);
  }

  .taken {
    fill: var(--color-chart-1);
    opacity: 0.25;
  }

  line {
    stroke: var(--color-line-subtle);
  }

  text {
    fill: var(--color-ink-muted);
    font-size: 12px;
  }

  polyline {
    fill: none;
    stroke: var(--color-chart-1);
    stroke-width: 3;
  }

  .moon {
    stroke: var(--color-ink);
    stroke-width: 2;
    stroke-dasharray: 8 6;
  }

  figcaption {
    color: var(--color-ink-muted);
    font-size: var(--text-caption);
  }
</style>
