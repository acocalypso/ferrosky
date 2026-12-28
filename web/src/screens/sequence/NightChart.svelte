<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* The night at a glance: altitude of the planned targets and the Moon, and who is recorded when. */
  import { formatNumber } from "$core/format";
  import { locale, t } from "$core/i18n.svelte";
  import { clock, hourTicks, type Span } from "../targets/logic";
  import { altitudeAt, marks, risen, spanOf, type Curve, type Visit } from "./nightplan";

  interface Props {
    range: Span;
    visits: readonly Visit[];
    /** Per target, in the order of the plan. */
    curves: readonly { id: string; curve: Curve }[];
    moon: Curve;
    dark: readonly Span[];
    zone: string | null;
    nameOf: (id: string) => string;
    toneOf: (id: string) => number;
  }
  let { range, visits, curves, moon, dark, zone, nameOf, toneOf }: Props = $props();

  let width = $state(320);
  let pointer = $state<number | null>(null);
  const left = 34;
  const right = 8;
  const top = 8;
  const sky = 160;
  const band = 40;
  const floor = top + sky;
  const height = floor + band + 22;
  /** With more targets than this a curve is drawn only during its visits. */
  const WHOLE = 6;

  const inner = $derived(Math.max(10, width - left - right));
  const x = (ms: number) =>
    left + (Math.min(1, Math.max(0, (ms - range.start) / (range.end - range.start)))) * inner;
  const y = (deg: number) => floor - (Math.min(90, Math.max(0, deg)) / 90) * sky;
  const points = (part: Curve) => part.map(([ms, deg]) => `${x(ms)},${y(deg)}`).join(" ");
  const time = (ms: number) => clock(ms, zone, locale.current);

  const hours = $derived((range.end - range.start) / 3_600_000);
  const step = $derived([1, 2, 3, 6].find((s) => (inner / hours) * s > 48) ?? 12);
  const curveOf = (id: string) => curves.find((c) => c.id === id)?.curve ?? [];
  const moonParts = $derived(risen(moon, range));
  const peak = $derived(moonParts.flat().reduce<readonly [number, number] | null>((a, b) => (a && a[1] >= b[1] ? a : b), null));
  const events = $derived(visits.flatMap(marks));
  const now = Date.now();
  const nowInside = $derived(now >= range.start && now <= range.end);

  function follow(event: PointerEvent & { currentTarget: SVGElement }): void {
    const at = event.clientX - event.currentTarget.getBoundingClientRect().left;
    pointer = at < left || at > left + inner ? null : range.start + ((at - left) / inner) * (range.end - range.start);
  }
  const reading = $derived.by(() => {
    if (pointer === null) return "";
    const ms = pointer;
    const visit = visits.find((v) => ms >= spanOf(v).start && ms < spanOf(v).end);
    const altitude = (name: string, curve: Curve) => {
      const value = altitudeAt(curve, ms);
      return value === null ? [] : [`${name} ${formatNumber(Math.round(value))}°`];
    };
    return [
      time(ms),
      ...(visit ? [t("sequence.night.chart.recording", { target: nameOf(visit.targetId) })] : []),
      ...curves.slice(0, WHOLE).flatMap((c) => altitude(nameOf(c.id), c.curve)),
      ...altitude(t("sequence.night.chart.moon"), moon),
    ].join(", ");
  });
</script>

<figure bind:clientWidth={width}>
  <!-- The list below the chart says the same in words. -->
  <svg {width} {height} aria-hidden="true" onpointermove={follow} onpointerdown={follow} onpointerleave={() => (pointer = null)}>
    <rect class="sky" x={left} y={top} width={inner} height={sky + band} />
    {#each dark as span (span.start)}
      <rect class="dark" x={x(span.start)} y={top} width={x(span.end) - x(span.start)} height={sky} />
    {/each}
    {#each hourTicks(range, zone, step) as tick (tick)}
      <line class="grid" x1={x(tick)} x2={x(tick)} y1={top} y2={floor + band + 4} />
      <text x={x(tick)} y={height - 4} text-anchor="middle">{time(tick)}</text>
    {/each}
    {#each [0, 30, 60, 90] as deg (deg)}
      <line class="level" x1={left} x2={left + inner} y1={y(deg)} y2={y(deg)} />
      <text x={left - 4} y={y(deg) + 4} text-anchor="end">{deg}°</text>
    {/each}
    {#if curves.length <= WHOLE}
      {#each curves as { id, curve } (id)}
        {#each risen(curve, range) as part, i (i)}
          <polyline class="tone{toneOf(id)}" points={points(part)} />
        {/each}
      {/each}
    {/if}
    {#each visits as visit (visit.start)}
      {const span = $derived(spanOf(visit))}
      {const wide = $derived(x(span.end) - x(span.start))}
      {#each risen(curveOf(visit.targetId), span) as part, i (i)}
        <polyline class="tone{toneOf(visit.targetId)} recording" points={points(part)} />
      {/each}
      <rect class="visit tone{toneOf(visit.targetId)}" x={x(span.start)} y={floor} width={wide} height={band} />
      {#if wide > 40}
        <svg x={x(span.start)} y={floor} width={wide - 4} height={band}>
          <text class="name" x="6" y="16">{nameOf(visit.targetId)}</text>
        </svg>
      {/if}
      {#each marks(visit) as mark, i (i)}
        {#if mark.kind === "flip"}
          <path class="mark" d="M{x(mark.ms)} {floor + 24}l6 6l-6 6l-6 -6z" />
        {:else}
          <circle class="mark" cx={x(mark.ms)} cy={floor + 30} r="3" />
        {/if}
      {/each}
    {/each}
    {#each moonParts as part, i (i)}
      <polyline class="moon" points={points(part)} />
    {/each}
    {#if peak}
      <text class="moon-name" x={Math.min(left + inner - 20, Math.max(left + 20, x(peak[0])))} y={y(peak[1]) < top + 18 ? y(peak[1]) + 16 : y(peak[1]) - 6} text-anchor="middle">
        {t("sequence.night.chart.moon")}
      </text>
    {/if}
    {#if nowInside}<line class="now" x1={x(now)} x2={x(now)} y1={top} y2={floor + band} />{/if}
    {#if pointer !== null}<line class="level" x1={x(pointer)} x2={x(pointer)} y1={top} y2={floor + band} />{/if}
  </svg>
  <p class="reading tabular" aria-hidden="true">{reading}</p>
  <figcaption>
    {#if curves.length > 0}<span><i class="curve"></i>{t("sequence.night.chart.curve")}</span>{/if}
    {#if moonParts.length > 0}<span><i class="moon"></i>{t("sequence.night.chart.moonAltitude")}</span>{/if}
    {#if dark.length > 0}<span><i class="dark"></i>{t("sequence.night.chart.dark")}</span>{/if}
    {#if events.some((e) => e.kind === "focus")}<span><i class="focus"></i>{t("sequence.night.chart.focus")}</span>{/if}
    {#if events.some((e) => e.kind === "flip")}<span><i class="flip"></i>{t("sequence.night.chart.flip")}</span>{/if}
    {#if nowInside}<span><i class="now"></i>{t("sequence.night.chart.now")}</span>{/if}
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
    touch-action: pan-y;
  }
  text {
    fill: var(--color-ink-muted);
  }
  .sky {
    fill: var(--color-line-subtle);
  }
  rect.dark {
    fill: var(--color-ground);
  }
  :global([data-theme="day"]) rect.dark {
    fill: black;
    opacity: 0.2;
  }
  .grid {
    stroke: var(--color-line-subtle);
  }
  .level {
    stroke: var(--color-line);
  }
  .tone0 {
    --tone: var(--color-chart-1);
  }
  .tone1 {
    --tone: var(--color-chart-2);
  }
  .tone2 {
    --tone: var(--color-chart-3);
  }
  .tone3 {
    --tone: var(--color-success);
  }
  /* A name is readable on the two brighter reds only. */
  :global([data-theme="night"]) .tone2 {
    --tone: var(--color-chart-1);
  }
  :global([data-theme="night"]) .tone3 {
    --tone: var(--color-chart-2);
  }
  polyline {
    fill: none;
    stroke: var(--tone);
  }
  polyline.recording {
    stroke-width: 4;
  }
  polyline.moon {
    stroke: var(--color-ink);
    stroke-width: 2;
    stroke-dasharray: 8 6;
  }
  .moon-name {
    fill: var(--color-ink);
  }
  .visit {
    fill: var(--tone);
    stroke: var(--color-raised);
    stroke-width: 2;
  }
  .name {
    fill: var(--color-on-accent);
    font-weight: var(--weight-strong);
  }
  .mark {
    fill: var(--color-on-accent);
  }
  /* Red light has one ink: only the ground stands out on a red block. */
  :global([data-theme="night"]) .name,
  :global([data-theme="night"]) .mark {
    fill: var(--color-ground);
  }
  line.now {
    stroke: var(--color-ink);
    stroke-width: 2;
  }
  .reading {
    min-height: 1.5em;
    font-size: var(--text-caption);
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
    flex: none;
    width: 24px;
    border-top: 4px solid var(--color-ink);
  }
  i.moon {
    border-top: 2px dashed var(--color-ink);
  }
  i.now {
    width: 0;
    height: 14px;
    border-top: 0;
    border-left: 2px solid var(--color-ink);
  }
  i.dark {
    height: 12px;
    border: var(--stroke-line) solid var(--color-line);
    background: var(--color-ground);
  }
  :global([data-theme="day"]) i.dark {
    background: color-mix(in srgb, black 20%, var(--color-line-subtle));
  }
  i.focus,
  i.flip {
    width: 7px;
    height: 7px;
    border: 0;
    border-radius: 50%;
    background: var(--color-ink);
  }
  i.flip {
    width: 9px;
    height: 9px;
    border-radius: 0;
    transform: rotate(45deg);
  }
</style>
