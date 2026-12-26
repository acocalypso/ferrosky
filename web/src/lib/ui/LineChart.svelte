<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import { onMount, untrack } from "svelte";
  import type uPlot from "uplot";
  import { tokenColor, watchSurface, type Surface } from "./surface";
  import type { ChartSeries } from "./types";

  interface Props {
    /** What the chart shows and its current values, read by screen readers. */
    summary: string;
    x: ReadonlyArray<number>;
    series: ReadonlyArray<ChartSeries>;
    height?: number;
    formatX?: (value: number) => string;
    formatY?: (value: number) => string;
    /** Fixed y range; automatic when absent. */
    yRange?: readonly [number, number];
    /** Shown while there is no point to draw. */
    emptyText: string;
    /** Draw a line across positions without a value (series with their own x positions). */
    spanGaps?: boolean;
  }
  let {
    summary,
    x,
    series,
    height = 240,
    formatX = String,
    formatY = String,
    yRange,
    emptyText,
    spanGaps = false,
  }: Props = $props();

  /** Line styles tell series apart where colour cannot (night). */
  const dashes: ReadonlyArray<number[]> = [[], [8, 4], [2, 3]];

  let host: HTMLDivElement | undefined = $state();
  let surface: Surface | undefined;
  let chart: uPlot | undefined;
  let library: typeof uPlot | undefined;
  let signature = "";

  function draw() {
    if (!host || !library) return;
    const width = host.clientWidth;
    if (width === 0 || x.length === 0) {
      chart?.destroy();
      chart = undefined;
      return;
    }
    const ink = tokenColor(host, "--color-ink-muted");
    const grid = tokenColor(host, "--color-line-subtle");
    const colors = series.map((_, i) => tokenColor(host as HTMLElement, `--color-chart-${(i % 3) + 1}`));
    const data = [
      [...x],
      ...series.map((entry) => [...entry.values]),
    ] as unknown as uPlot.AlignedData;
    const next = JSON.stringify([ink, grid, colors, height, yRange, series.map((s) => s.label)]);
    if (chart && next === signature) {
      chart.setSize({ width, height });
      chart.setData(data);
      return;
    }
    signature = next;
    chart?.destroy();
    const font = `12px ${getComputedStyle(host).fontFamily}`;
    const axis = (format: (value: number) => string): uPlot.Axis => ({
      stroke: ink,
      font,
      grid: { stroke: grid, width: 1 },
      ticks: { stroke: grid, width: 1 },
      values: (_, splits) => splits.map((value) => format(value)),
    });
    chart = new library(
      {
        width,
        height,
        legend: { show: false },
        cursor: { show: false },
        select: { show: false, left: 0, top: 0, width: 0, height: 0 },
        scales: {
          x: { time: false },
          y: yRange ? { range: [yRange[0], yRange[1]] } : {},
        },
        axes: [axis((value) => formatX(value)), { ...axis((value) => formatY(value)), size: 56 }],
        series: [
          {},
          ...series.map((entry, i) => ({
            label: entry.label,
            stroke: colors[i],
            width: 2,
            dash: dashes[i % dashes.length],
            points: { show: false },
            spanGaps,
          })),
        ],
      },
      data,
      host,
    );
  }

  onMount(() => {
    let dead = false;
    void import("uplot").then((module) => {
      if (dead || !host) return;
      library = module.default;
      surface = watchSurface(host, draw);
    });
    return () => {
      dead = true;
      surface?.destroy();
      chart?.destroy();
      chart = undefined;
    };
  });

  $effect(() => {
    // Redraw when anything that is drawn changes.
    void [x, height, yRange, formatX, formatY, ...series.map((entry) => entry.values)];
    untrack(() => surface?.request());
  });
</script>

<figure>
  <figcaption class="sr-only">{summary}</figcaption>
  <div class="frame" style:height="{height}px">
    <div bind:this={host} class="plot" aria-hidden="true"></div>
    {#if x.length === 0}<p>{emptyText}</p>{/if}
  </div>
  {#if series.length > 1}
    <ul aria-hidden="true">
      {#each series as entry, i (i)}
        <li>
          <svg width="32" height="8"
            ><line
              x1="0"
              y1="4"
              x2="32"
              y2="4"
              stroke="var(--color-chart-{(i % 3) + 1})"
              stroke-width="3"
              stroke-dasharray={dashes[i % dashes.length]?.join(" ")}
            /></svg
          >
          {entry.label}
        </li>
      {/each}
    </ul>
  {/if}
</figure>

<style>
  figure {
    display: flex;
    flex-direction: column;
    gap: var(--space-2);
    min-width: 0;
  }

  .frame {
    position: relative;
    background: var(--color-viewport);
  }

  .plot {
    width: 100%;
    overflow: hidden;
  }

  p {
    position: absolute;
    inset: 0;
    display: grid;
    place-content: center;
    padding: var(--space-4);
    text-align: center;
  }

  ul {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-4);
    list-style: none;
    font-size: var(--text-caption);
  }

  li {
    display: inline-flex;
    align-items: center;
    gap: var(--space-2);
  }

  /* The layout uPlot needs; its own stylesheet has colours outside the themes. */
  .plot :global(.uplot),
  .plot :global(.u-wrap) {
    position: relative;
  }

  .plot :global(.u-under),
  .plot :global(.u-over),
  .plot :global(.u-axis) {
    position: absolute;
  }

  .plot :global(canvas) {
    display: block;
    position: relative;
    width: 100%;
    height: 100%;
  }
</style>
