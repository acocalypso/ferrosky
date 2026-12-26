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

  interface Props {
    view: View;
    stale: Stale | null;
    now: number;
    /** The motors turn the axes: nobody may touch the knobs. */
    motors?: boolean;
  }
  let { view, stale, now, motors = false }: Props = $props();

  const m = $derived(view.good?.m);
  const arcmin = (value: number | null | undefined) =>
    value == null ? "—" : `${formatNumber(Math.abs(value), 1)}′`;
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
  <p class="total tabular">
    <span>{t("polar.adjust.total")}</span>
    <strong>{arcmin(m?.totalErrorArcmin)}</strong>
    <span>{m ? t("polar.adjust.tolerance", { value: formatNumber(m.toleranceArcmin) }) : ""}</span>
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
        <strong class="word">
          {stale ? t("polar.adjust.wait") : item.move ? words(item.move) : m ? t("polar.adjust.onTarget") : ""}
        </strong>
        <span class="value tabular">{arcmin(item.value)}</span>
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
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    column-gap: var(--space-section);
    text-align: center;
    justify-content: center;
  }

  .status {
    flex-basis: 100%;
    min-height: 2.8em;
    display: grid;
    place-content: center;
    font-size: var(--text-title);
    border: var(--stroke-emphasis) solid transparent;
  }

  .stale .status {
    border-color: var(--color-danger);
    color: var(--color-danger);
  }

  .age {
    flex-basis: 100%;
    color: var(--color-ink-muted);
  }

  .total {
    flex-basis: 100%;
    display: flex;
    flex-wrap: wrap;
    justify-content: center;
    align-items: baseline;
    column-gap: var(--space-3);
  }

  .total strong {
    font-size: clamp(3rem, 14vw, 5.5rem);
    line-height: 1.1;
  }

  .axes {
    flex-basis: 100%;
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: var(--space-2);
  }

  .axis {
    display: grid;
    justify-items: center;
    align-content: start;
    padding: var(--space-2) var(--space-1);
    border: var(--stroke-emphasis) solid var(--color-line-subtle);
    border-radius: var(--radius-card);
    background: var(--color-surface);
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

  svg {
    width: clamp(3.5rem, 22vw, 8rem);
    height: clamp(3.5rem, 22vw, 8rem);
    fill: none;
    stroke: currentColor;
    stroke-width: 3;
    stroke-linecap: round;
    stroke-linejoin: round;
  }

  .word {
    min-height: 2.4em;
    font-size: clamp(1.5rem, 7vw, 2.75rem);
    line-height: 1.15;
    overflow-wrap: anywhere;
    hyphens: auto;
  }

  .value {
    font-size: clamp(1.75rem, 9vw, 3.5rem);
    font-weight: var(--weight-strong);
  }

  .turns {
    font-size: clamp(1.125rem, 4.5vw, 1.5rem);
    line-height: 1.2;
    overflow-wrap: anywhere;
  }

  .axes svg {
    color: var(--color-accent);
  }

  /* Reserve the bottom of the portrait viewport for pause and stop. */
  @media (max-width: 559px) and (max-height: 740px) {
    .status {
      min-height: 1.5em;
    }

    .axis {
      padding-block: var(--space-1);
    }

    .total strong {
      font-size: 2.25rem;
    }

    svg {
      width: 2.75rem;
      height: 2.75rem;
    }

    .word {
      font-size: 1.25rem;
    }

    .value {
      font-size: 1.625rem;
    }

    .turns {
      font-size: 1rem;
    }
  }

  /* Phone held sideways: everything in one row below the status. */
  @media (max-height: 500px) and (min-width: 560px) {
    .status {
      flex-basis: 40%;
      min-height: 2em;
    }

    .age,
    .total {
      flex-basis: auto;
    }

    .total strong {
      font-size: 2.5rem;
    }

    .axis {
      grid-template-columns: auto 1fr;
      column-gap: var(--space-2);
      align-items: center;
    }

    .name {
      grid-column: 1 / -1;
    }

    svg {
      grid-row: span 2;
      width: 4rem;
      height: 4rem;
    }

    .word {
      min-height: 1.2em;
      font-size: 1.75rem;
    }

    .value {
      font-size: 1.75rem;
    }
  }
</style>
