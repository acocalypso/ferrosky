<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import { onMount, untrack } from "svelte";
  import { prepare, tokenColor, watchSurface, type Surface } from "./surface";
  import type { HistogramMarker } from "./types";

  interface Props {
    /** What the histogram shows, read by screen readers. */
    summary: string;
    /** Pixel counts per bin, dark to bright. */
    bins: ArrayLike<number>;
    /** Logarithmic counts, which keeps faint tails visible. */
    log?: boolean;
    markers?: ReadonlyArray<HistogramMarker>;
    height?: number;
    emptyText: string;
  }
  let { summary, bins, log = true, markers = [], height = 120, emptyText }: Props = $props();

  let canvas: HTMLCanvasElement | undefined = $state();
  let surface: Surface | undefined;

  function draw() {
    if (!canvas?.parentElement) return;
    const ready = prepare(canvas);
    if (!ready) return;
    const { context, width, height: h } = ready;
    context.clearRect(0, 0, width, h);
    const count = bins.length;
    const scale = (value: number) => (log ? Math.log1p(value) : value);
    let peak = 0;
    for (let i = 0; i < count; i += 1) peak = Math.max(peak, scale(bins[i] ?? 0));
    if (count > 0 && peak > 0) {
      context.fillStyle = tokenColor(canvas.parentElement, "--color-chart-2");
      context.beginPath();
      context.moveTo(0, h);
      for (let i = 0; i < count; i += 1) {
        const y = h - (scale(bins[i] ?? 0) / peak) * (h - 4);
        context.lineTo((i / count) * width, y);
        context.lineTo(((i + 1) / count) * width, y);
      }
      context.lineTo(width, h);
      context.fill();
    }
    context.strokeStyle = tokenColor(canvas.parentElement, "--color-marker");
    context.lineWidth = 2;
    for (const marker of markers) {
      const at = Math.min(width - 1, Math.max(1, marker.position * width));
      context.beginPath();
      context.moveTo(at, 0);
      context.lineTo(at, h);
      context.stroke();
    }
  }

  onMount(() => {
    if (canvas) surface = watchSurface(canvas, draw);
    return () => surface?.destroy();
  });

  $effect(() => {
    void [bins, log, markers, height];
    untrack(() => surface?.request());
  });
</script>

<figure>
  <figcaption class="sr-only">{summary}</figcaption>
  <div class="frame" style:height="{height}px">
    <canvas bind:this={canvas} aria-hidden="true"></canvas>
    {#if bins.length === 0}<p>{emptyText}</p>{/if}
  </div>
  {#if markers.length > 0}
    <ul aria-hidden="true">
      {#each markers as marker (marker.label)}<li class="tabular">{marker.label}</li>{/each}
    </ul>
  {/if}
</figure>

<style>
  figure {
    display: flex;
    flex-direction: column;
    gap: var(--space-1);
    min-width: 0;
  }

  .frame {
    position: relative;
    background: var(--color-viewport);
    border: var(--stroke-line) solid var(--color-line-subtle);
  }

  canvas {
    display: block;
    width: 100%;
    height: 100%;
  }

  p {
    position: absolute;
    inset: 0;
    display: grid;
    place-content: center;
    text-align: center;
  }

  ul {
    display: flex;
    flex-wrap: wrap;
    justify-content: space-between;
    gap: var(--space-2);
    list-style: none;
    font-size: var(--text-caption);
  }
</style>
