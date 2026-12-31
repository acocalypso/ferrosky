<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /*
   * What the time of the night went into: one row per target and per use. Rows instead of colours,
   * so the red light of the night hides nothing. Count and average are text, so a finger reaches them.
   */
  import { formatDuration, formatNumber } from "$core/format";
  import { locale, t } from "$core/i18n.svelte";
  import { clock, hourTicks, type Span } from "../targets/logic";
  import { band, type Lane } from "./reports";

  interface Props {
    lanes: readonly Lane[];
    range: Span;
    zone: string | null;
    nameOf: (lane: Lane) => string;
  }
  let { lanes, range, zone, nameOf }: Props = $props();

  const HEIGHT = 20;
  let width = $state(0);

  const hours = $derived((range.end - range.start) / 3_600_000);
  const step = $derived([1, 2, 3, 6].find((s) => (width / hours) * s > 56) ?? 12);
  const ticks = $derived(hourTicks(range, zone, step));
  const x = (ms: number) => ((ms - range.start) / (range.end - range.start)) * width;
  /** The first and the last hour stay inside the band. */
  const inside = (at: number) => Math.min(width - 18, Math.max(18, at));
</script>

<div class="course">
  <ul>
    {#each lanes as lane, i (i)}
      <li>
        <span class={["name", { strong: lane.target !== null }]}>{nameOf(lane)}</span>
        <span class="figures tabular">{formatDuration(lane.seconds)}, {formatNumber(lane.share, 0)} %</span>
        <span class="count tabular">
          {#if lane.count > 0}
            {t("sequence.reports.times", { count: lane.count, mean: formatDuration(lane.seconds / lane.count) })}
          {/if}
        </span>
        <svg class="band" height={HEIGHT} aria-hidden="true">
          {#each ticks as tick (tick)}<line x1={x(tick)} x2={x(tick)} y1="0" y2={HEIGHT} />{/each}
          <path class={{ exposure: lane.target !== null }} d={band(lane.pieces, range, width, HEIGHT)} />
        </svg>
      </li>
    {/each}
  </ul>
  <div class="row" aria-hidden="true">
    <div class="band hours" bind:clientWidth={width}>
      <svg {width} height="18">
        {#each ticks as tick (tick)}
          <text x={inside(x(tick))} y="13" text-anchor="middle">{clock(tick, zone, locale.current)}</text>
        {/each}
      </svg>
    </div>
  </div>
</div>

<style>
  .course {
    container-type: inline-size;
    min-width: 0;
  }

  ul {
    list-style: none;
  }

  li,
  .row {
    display: grid;
    grid-template: "name figures" auto "band band" auto "count count" auto / minmax(0, 1fr) auto;
    gap: 0 var(--space-3);
    align-items: center;
  }

  li {
    padding-block: var(--space-1);
  }

  .name {
    grid-area: name;
    overflow-wrap: anywhere;
  }

  .strong {
    font-weight: var(--weight-strong);
  }

  .figures {
    grid-area: figures;
    text-align: right;
  }

  .count {
    grid-area: count;
    color: var(--color-ink-muted);
    font-size: var(--text-caption);
  }

  .band {
    grid-area: band;
    display: block;
    width: 100%;
    background: var(--color-viewport);
  }

  .hours {
    overflow: hidden;
    background: none;
  }

  line {
    stroke: var(--color-line);
    opacity: 0.4;
  }

  path {
    fill: var(--color-ink-muted);
  }

  .exposure {
    fill: var(--color-accent);
  }

  text {
    fill: var(--color-ink-muted);
    font-size: 12px;
  }

  /* All columns have a fixed width, so the bands of the rows stand below each other. */
  @container (min-width: 60rem) {
    li,
    .row {
      grid-template: "name band figures count" auto / minmax(0, 22%) minmax(0, 1fr) 9.5rem 14rem;
    }

    .count {
      font-size: inherit;
    }
  }
</style>
