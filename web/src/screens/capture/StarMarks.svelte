<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* Rings with the half-flux radius around the stars, over the image viewer. */
  import { formatNumber } from "$core/format";
  import type { OverlayView } from "$ui/types";
  import { marks, type Stars } from "./stars";

  interface Props {
    stars: Stars;
    view: OverlayView;
    rotated: boolean;
    /** How many rings there are. */
    drawn: number;
  }
  let { stars, view, rotated, drawn = $bindable() }: Props = $props();

  /** Screen pixels per pixel of the picture; the shown preview may be smaller than the picture. */
  const scale = $derived((view.scale * view.width) / stars.widthPx);
  const shown = $derived(marks(stars, scale, rotated));
  $effect(() => {
    drawn = shown.length;
  });
</script>

<svg
  viewBox="0 0 {stars.widthPx} {stars.heightPx}"
  preserveAspectRatio="none"
  aria-hidden="true"
  data-testid="star-marks"
  stroke-width={1.5 / scale}
  font-size={12 / scale}
>
  {#each shown as mark, index (index)}
    <circle cx={mark.x} cy={mark.y} r={mark.r} />
    {#if mark.labelled}
      <text x={mark.x + mark.r + 3 / scale} y={mark.y + 4 / scale} stroke-width={2 / scale}>{formatNumber(mark.hfr, 1)}</text>
    {/if}
  {/each}
</svg>

<style>
  svg {
    display: block;
    width: 100%;
    height: 100%;
  }

  circle {
    fill: none;
    stroke: var(--color-marker);
  }

  /* The outline keeps the number readable on a bright star. */
  text {
    fill: var(--color-marker);
    stroke: var(--color-viewport);
    font-weight: var(--weight-strong);
    paint-order: stroke;
  }
</style>
