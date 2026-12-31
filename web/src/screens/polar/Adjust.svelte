<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /*
   * The adjustment readout, used standing at the mount: large, fixed in size, and without a
   * direction whenever the numbers are not current.
   */
  import { formatNumber } from "$core/format";
  import { t } from "$core/i18n.svelte";
  import { altitudeMove, azimuthMove, type Move } from "./direction";
  import { turnsLeft } from "./knobs";
  import { ageS, type Stale, type View } from "./model";
  import Target from "./Target.svelte";
  import { angle } from "./target";

  interface Props {
    view: View;
    stale: Stale | null;
    now: number;
    /** The motors turn the axes: nobody may touch the knobs. */
    motors?: boolean;
  }
  let { view, stale, now, motors = false }: Props = $props();

  const m = $derived(view.good?.m);
  const age = $derived(Math.round(ageS(view, now)));
  const within = $derived(!stale && m?.totalErrorArcmin != null && m.totalErrorArcmin <= m.toleranceArcmin);

  const axes = $derived(
    m
      ? [
          { axis: "azimuth", value: m.azimuthErrorArcmin, move: azimuthMove(m.azimuthErrorArcmin ?? 0, m.northern), turns: turnsLeft(m.azimuthTurns) },
          { axis: "altitude", value: m.altitudeErrorArcmin, move: altitudeMove(m.altitudeErrorArcmin ?? 0, m.northern), turns: turnsLeft(m.altitudeTurns) },
        ]
      : [{ axis: "azimuth", value: null, move: null, turns: null }, { axis: "altitude", value: null, move: null, turns: null }],
  );

  // One arrow pointing up, turned.
  const TURN: Record<Move["arrow"], number> = { up: 0, right: 90, down: 180, left: 270 };

  const words = (move: Move) =>
    move.compass ? t(`polar.move.${move.arrow}.${move.compass}`) : t(`polar.move.${move.arrow}`);
</script>

<section class={["readout", { stale: stale !== null }]} aria-label={t("polar.adjust.title")}>
  <p class="status" role="status">
    {#if stale}
      <strong>{t(`polar.stale.${stale}`)}</strong>
    {:else}
      <strong>
        {motors ? t("polar.adjuster.handsOff") : within ? t("polar.adjust.within") : t("polar.adjust.live")}
      </strong>
    {/if}
  </p>
  <p class="age tabular">{view.good ? t("polar.adjust.age", { seconds: age }) : " "}</p>
  <div class="target"><Target {view} stale={stale !== null} {within} /></div>
  <p class={["total", "tabular", { within }]}>
    <strong>{angle(m?.totalErrorArcmin)}</strong>
    <span>
      {t("polar.adjust.total")}{#if m?.initialTotalErrorArcmin != null}, {t("polar.adjust.start", { value: angle(m.initialTotalErrorArcmin) })}{/if}
    </span>
    {#if m}<span class="aim">{t("polar.adjust.tolerance", { value: angle(m.toleranceArcmin) })}</span>{/if}
  </p>
  <div class="axes">
    {#each axes as item (item.axis)}
      <div class="axis" data-axis={item.axis} data-arrow={stale ? "none" : (item.move?.arrow ?? "none")}>
        <span class="name">{t(`polar.adjust.${item.axis}`)}</span>
        <svg viewBox="0 0 24 24" aria-hidden="true">
          {#if stale}
            <path d="M12 5v9M12 18v1" />
          {:else if item.move}
            <path d="M12 21V3M4 11l8-8 8 8" transform="rotate({TURN[item.move.arrow]} 12 12)" />
          {:else if m}
            <path d="M4 13l5 5L20 6" />
          {/if}
        </svg>
        <span class="value tabular">{angle(item.value)}</span>
        <strong class="word">
          {stale ? t("polar.adjust.wait") : item.move ? words(item.move) : m ? t("polar.adjust.onTarget") : ""}
        </strong>
        {#if item.turns && !stale && !motors}
          <span class="turns tabular">
            {t(item.turns.clockwise ? "polar.adjust.clockwise" : "polar.adjust.counterclockwise", { turns: formatNumber(item.turns.amount, 2) })}
          </span>
        {/if}
      </div>
    {/each}
  </div>
</section>

<style>
  .readout {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: var(--space-2);
    text-align: center;
  }

  .status {
    min-height: 1.5em;
    display: grid;
    place-content: center;
    font-size: var(--text-title);
    border: var(--stroke-emphasis) solid transparent;
  }

  .stale .status {
    border-color: var(--color-danger);
    color: var(--color-danger);
  }

  .age,
  .total span {
    color: var(--color-ink-muted);
  }

  .total {
    display: flex;
    flex-wrap: wrap;
    justify-content: center;
    column-gap: var(--space-3);
  }

  .total strong {
    flex-basis: 100%;
    font-size: clamp(3rem, 15vw, 5.5rem);
    line-height: 1.1;
  }

  .total.within strong,
  .total .aim {
    color: var(--color-success);
  }

  .axes {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: var(--space-2);
  }

  .axis {
    display: grid;
    grid-template-columns: auto minmax(0, 1fr);
    align-items: center;
    align-content: start;
    column-gap: var(--space-2);
    padding: var(--space-2);
    border: var(--stroke-emphasis) solid var(--color-line-subtle);
    border-radius: var(--radius-card);
    background: var(--color-surface);
    text-align: left;
  }

  .stale .axis {
    border-style: dashed;
    border-color: var(--color-danger);
  }

  .stale .value,
  .stale .total strong {
    color: var(--color-ink-muted);
    text-decoration: line-through;
  }

  .name,
  .word,
  .turns {
    grid-column: 1 / -1;
  }

  .name {
    color: var(--color-ink-muted);
  }

  .axis svg {
    width: clamp(2.5rem, 12vw, 4.5rem);
    height: clamp(2.5rem, 12vw, 4.5rem);
    fill: none;
    stroke: currentColor;
    stroke-width: 3;
    stroke-linecap: round;
    stroke-linejoin: round;
    color: var(--color-accent);
  }

  .value {
    font-size: clamp(1.375rem, 6.5vw, 2.75rem);
    font-weight: var(--weight-strong);
    line-height: 1.1;
  }

  .word {
    font-size: clamp(1.125rem, 5vw, 1.75rem);
    line-height: 1.2;
    overflow-wrap: anywhere;
    hyphens: auto;
  }

  .turns {
    overflow-wrap: anywhere;
  }

  /* Keep pause and stop on a short phone. */
  @media (max-width: 559px) and (max-height: 740px) {
    .readout {
      grid-template-columns: minmax(0, 1fr) minmax(0, 1fr);
      gap: var(--space-1);
      align-items: center;
    }

    .status,
    .age,
    .axes {
      grid-column: 1 / -1;
    }

    .total {
      flex-direction: column;
      align-items: center;
    }

    .total strong {
      flex-basis: auto;
    }

    .total strong {
      font-size: 2.25rem;
    }

    .axis {
      padding-block: var(--space-1);
    }

    .axis svg {
      width: 2rem;
      height: 2rem;
    }

    .value {
      font-size: 1.375rem;
    }

    .word {
      font-size: 1.125rem;
    }
  }

  /* With room at the side the target stands left of the numbers. */
  @media (min-width: 700px), (max-height: 500px) and (min-width: 560px) {
    .readout {
      grid-template-columns: minmax(0, 2fr) minmax(0, 3fr);
      column-gap: var(--space-section);
      align-items: center;
    }

    .status,
    .age {
      grid-column: 1 / -1;
    }

    .target {
      grid-row: 3 / span 2;
      align-self: center;
    }
  }

  @media (max-height: 500px) and (min-width: 560px) {
    .status,
    .age {
      grid-column: auto;
      align-self: center;
    }

    .target {
      grid-row: 2 / span 2;
    }

    .total strong {
      font-size: 2.5rem;
    }

    .axis svg {
      width: 2.5rem;
      height: 2.5rem;
    }

    .value,
    .word {
      font-size: 1.375rem;
    }
  }
</style>
