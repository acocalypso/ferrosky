<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* One value of every picture of the night. A click opens the nearest picture. */
  import { formatNumber } from "$core/format";
  import { locale, t } from "$core/i18n.svelte";
  import { clock } from "../targets/logic";
  import type { Summary } from "./logic";
  import { look, range, ticks, timeTicks, valueOf, valueText, type Value } from "./night";

  interface Props {
    value: Value;
    items: readonly Summary[];
    filters: readonly string[];
    /** The picture with a ring around its point. */
    chosen: string;
    /** The picture under the pointer, or none. */
    onpoint: (id: string | null) => void;
    onopen: (id: string) => void;
    /** Time zone of the hours; the browser's without one. */
    zone?: string | null;
  }
  let { value, items, filters, chosen, onpoint, onopen, zone = null }: Props = $props();

  const HEIGHT = 150;
  const LEFT = 52;
  const BOTTOM = 22;
  /** A click further away than this hits nothing. */
  const REACH = 24;

  let width = $state(0);

  const known = $derived(
    items.flatMap((image) => {
      const number = valueOf(value, image);
      return number === null ? [] : [{ image, number, at: Date.parse(image.capturedAt) }];
    }),
  );
  const span = $derived([
    Date.parse(items[0]?.capturedAt ?? "") - 60_000,
    Date.parse(items.at(-1)?.capturedAt ?? "") + 60_000,
  ] as const);
  const [low, high] = $derived(range(known.map((point) => point.number)));
  const toX = (at: number) => LEFT + ((at - span[0]) / (span[1] - span[0])) * Math.max(1, width - LEFT - 8);
  const toY = (number: number) => 6 + ((high - number) / (high - low)) * (HEIGHT - BOTTOM - 6);
  const points = $derived(
    known.map((point) => ({ ...point, x: Math.round(toX(point.at) * 10) / 10, y: Math.round(toY(point.number) * 10) / 10 })),
  );
  // One path per filter keeps a night of 2000 pictures light.
  const paths = $derived(
    filters.map((filter, index) => {
      const { color, marker } = look(index);
      const own = points.filter((point) => (point.image.filter ?? "") === filter);
      return { color, d: own.map((point) => marker(point.x, point.y)).join("") };
    }),
  );
  const ring = $derived(points.find((point) => point.image.id === chosen));
  const levels = $derived(ticks(low, high, 5));
  const digits = $derived(Math.max(0, Math.min(3, -Math.floor(Math.log10((levels[1] ?? 1) - (levels[0] ?? 0)) + 1e-9))));
  const times = $derived(timeTicks(span[0], span[1], Math.max(1, Math.floor((width - LEFT) / 70)), zone));
  const name = $derived(t(`capture.night.${value}`));
  const summary = $derived(
    t("capture.night.summary", {
      count: known.length,
      low: valueText(value, Math.min(...known.map((point) => point.number))),
      high: valueText(value, Math.max(...known.map((point) => point.number))),
      last: valueText(value, known.at(-1)?.number ?? 0),
    }),
  );

  function nearest(event: MouseEvent & { currentTarget: SVGElement }): string | null {
    const box = event.currentTarget.getBoundingClientRect();
    const [x, y] = [event.clientX - box.left, event.clientY - box.top];
    let best: string | null = null;
    let distance = REACH;
    for (const point of points) {
      const d = Math.hypot(point.x - x, point.y - y);
      if (d < distance) [best, distance] = [point.image.id, d];
    }
    return best;
  }
</script>

<figure>
  <figcaption>{name}<span class="sr-only">: {summary}</span></figcaption>
  <div class="frame" bind:clientWidth={width}>
    <!-- The buttons above the charts do the same with the keyboard. -->
    <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
    <svg
      {width}
      height={HEIGHT}
      aria-hidden="true"
      data-testid="night-{value}"
      onpointermove={(event) => onpoint(nearest(event))}
      onpointerleave={() => onpoint(null)}
      onclick={(event) => {
        const id = nearest(event);
        if (id) onopen(id);
      }}
    >
      {#each levels as level (level)}
        <line x1={LEFT} x2={width} y1={toY(level)} y2={toY(level)} />
        <text x={LEFT - 6} y={toY(level) + 4} text-anchor="end">{formatNumber(level, digits)}</text>
      {/each}
      {#each times as at (at)}
        <line x1={toX(at)} x2={toX(at)} y1="0" y2={HEIGHT - BOTTOM} />
        <text x={Math.min(toX(at), width - 18)} y={HEIGHT - 6} text-anchor="middle">{clock(at, zone, locale.current)}</text>
      {/each}
      {#each paths as path, index (index)}
        <path d={path.d} style:stroke={path.color} />
      {/each}
      {#if ring}<circle cx={ring.x} cy={ring.y} r="9" />{/if}
    </svg>
  </div>
</figure>

<style>
  figure {
    min-width: 0;
  }

  figcaption {
    font-size: var(--text-caption);
    font-weight: var(--weight-strong);
  }

  .frame {
    overflow: hidden;
    background: var(--color-viewport);
  }

  svg {
    display: block;
    cursor: pointer;
  }

  line {
    stroke: var(--color-line-subtle);
  }

  text {
    fill: var(--color-ink-muted);
    font-size: 12px;
  }

  path {
    fill: none;
    stroke-width: 1.75;
  }

  circle {
    fill: none;
    stroke: var(--color-marker);
    stroke-width: 2;
  }
</style>
