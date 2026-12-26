<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* Crops of the corners, sides and centre with their star size, and the verdict in words. */
  import { onDestroy } from "svelte";
  import { api, image, unwrap } from "$core/api";
  import { formatNumber, formatTime } from "$core/format";
  import { problemText, t } from "$core/i18n.svelte";
  import { ErrorState, Skeleton } from "$ui";
  import { latest, type Summary } from "./logic";
  import { CORNERS_PERCENT, isWorse, zonePlace, type Tilt } from "./tilt";

  let { shown }: { shown: Summary } = $props();

  let found = $state.raw<{ tilt: Tilt; url: string } | null>(null);
  let error = $state.raw<unknown>(null);
  let attempt = $state(0);
  const id = $derived(shown.id);
  const loader = latest<{ tilt: Tilt; crops: Blob }>(
    ({ tilt, crops }) => {
      found = { tilt, url: URL.createObjectURL(crops) };
    },
    (problem) => (error = problem),
  );
  function forget() {
    loader.cancel();
    if (found) URL.revokeObjectURL(found.url);
  }
  $effect(() => {
    void attempt;
    const wanted = id;
    found = null;
    error = null;
    loader.run(async (signal) => {
      const [tilt, crops] = await Promise.all([
        unwrap(api.GET("/images/{id}/tilt", { params: { path: { id: wanted } }, signal })),
        image(`/images/${wanted}/aberration`, signal),
      ]);
      return { tilt, crops };
    });
  });
  onDestroy(forget);

  const place = (at: string) => t(`capture.tilt.${at}`);
  const percent = (value: number) => formatNumber(value, 0);
  const tilt = $derived(found?.tilt.tilt);
  const facts = $derived(
    [
      formatTime(shown.capturedAt),
      shown.targetName,
      shown.filter,
      found?.tilt.hfrPx == null ? null : `HFR ${formatNumber(found.tilt.hfrPx, 2)} px`,
      `${t("capture.stat.stars")} ${formatNumber(found?.tilt.starCount)}`,
    ]
      .filter(Boolean)
      .join(", "),
  );
</script>

{#if error}
  <ErrorState
    title={t("capture.tilt.failed")}
    message={problemText(error)}
    retryLabel={t("capture.retry")}
    onretry={() => (attempt += 1)}
  />
{:else if !found}
  <Skeleton label={t("capture.tilt.measuring")} lines={4} />
{:else}
  <!-- Focusable, so that the keyboard can scroll it on a small screen. -->
  <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
  <div class="inspector" role="group" aria-label={t("capture.tilt")} tabindex="0">
    <div class="words">
      {#if tilt}
        <h3>{t(`capture.tilt.level.${tilt.level}`)}</h3>
        <p>
          {tilt.level === "none"
            ? t("capture.tilt.even", { percent: percent(tilt.percent) })
            : t("capture.tilt.worse", {
                worse: place(tilt.worse),
                better: place(tilt.better),
                percent: percent(tilt.percent),
              })}
        </p>
      {:else}
        <h3>{t("capture.tilt.unknown")}</h3>
        <p>{t("capture.tilt.fewStars")}</p>
      {/if}
      {#if (found.tilt.cornersPercent ?? 0) >= CORNERS_PERCENT}
        <p>{t("capture.tilt.corners", { percent: percent(found.tilt.cornersPercent ?? 0) })}</p>
      {/if}
    </div>
    <div class="crops">
      <img src={found.url} alt="" />
      <ul>
        {#each found.tilt.zones as zone (`${zone.row}${zone.column}`)}
          <li class={{ worse: isWorse(zone, tilt) }}>
            <span class="sr-only">{place(zonePlace(zone))}: </span>
            <span class="plate tabular">HFR {zone.hfrPx == null ? "-" : formatNumber(zone.hfrPx, 2)}</span>
            <span class="sr-only">, {t("capture.stat.stars")} {zone.starCount}</span>
          </li>
        {/each}
      </ul>
    </div>
    <div class="notes">
      <p class="tabular">{facts}</p>
      <p>{t("capture.tilt.hint")}</p>
      {#if shown.viewRotated}<p>{t("capture.tilt.rotated")}</p>{/if}
    </div>
  </div>
{/if}

<style>
  .inspector {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
    min-width: 0;
  }

  .words {
    display: flex;
    flex-direction: column;
    gap: var(--space-2);
  }

  h3 {
    font-size: var(--text-section);
  }

  .notes {
    display: flex;
    flex-direction: column;
    gap: var(--space-2);
    color: var(--color-ink-muted);
    font-size: var(--text-caption);
  }

  .crops {
    position: relative;
    width: min(100%, 60dvh);
    min-width: 14rem;
    aspect-ratio: 1;
  }

  img {
    display: block;
    width: 100%;
    height: 100%;
  }

  ul {
    position: absolute;
    inset: 0;
    display: grid;
    grid-template: repeat(3, 1fr) / repeat(3, 1fr);
    list-style: none;
  }

  li {
    display: flex;
    align-items: flex-end;
    padding: var(--space-1);
  }

  .worse {
    outline: var(--stroke-focus) solid var(--color-warning);
    outline-offset: calc(-1 * var(--stroke-focus));
  }

  .plate {
    padding: 0 var(--space-1);
    background: var(--color-ground);
    font-size: var(--text-caption);
  }

  /* Beside each other where the window is wide but not high. */
  @media (min-width: 40rem) {
    .inspector {
      display: grid;
      grid-template: auto 1fr / auto minmax(12rem, 1fr);
      column-gap: var(--space-4);
    }

    .crops {
      grid-area: 1 / 1 / 3 / 2;
      width: min(26rem, 60dvh);
    }
  }
</style>
