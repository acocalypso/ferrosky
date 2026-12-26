<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import { api, unwrap } from "$core/api";
  import { formatNumber } from "$core/format";
  import { problemText, t } from "$core/i18n.svelte";
  import { resource } from "$core/resource.svelte";
  import { Card, ErrorState, LineChart, Segmented, Skeleton } from "$ui";
  import { MAX_STEPS, append, series, yRange, type Step, type Unit } from "./graph";

  // Loaded from the daemon's history, so a reload or a network drop loses nothing it still has.
  const history = resource<readonly Step[]>(
    async (signal) =>
      (await unwrap(api.GET("/guider/history", { params: { query: { limit: MAX_STEPS } }, signal }))).steps,
    { topics: ["guider.step"], reduce: (steps, event) => append(steps, event.data as unknown as Step) },
  );

  let range = $state("120");
  let scale = $state("0");
  let wanted = $state<Unit>("arcsec");
  const steps = $derived(history.data ?? []);
  const scaled = $derived(steps.length === 0 || steps.at(-1)?.raArcsec != null);
  const unit = $derived<Unit>(scaled ? wanted : "px");
  const data = $derived(series(steps, unit, Number(range)));
  const limits = $derived(yRange(data, Number(scale)));
  const mark = $derived(unit === "px" ? " px" : "″");

  /** Time before the newest step: short enough for a phone, and no locale's AM/PM. */
  function ago(second: number): string {
    const s = Math.max(0, Math.round((data.x.at(-1) ?? second) - second));
    return s < 60 ? `−${s} s` : `−${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
  }
  const value = (v: number) => formatNumber(v);
  const summary = $derived(
    t("guiding.graph.summary", {
      ra: formatNumber(data.ra.at(-1), 2) + mark,
      dec: formatNumber(data.dec.at(-1), 2) + mark,
    }),
  );
  let viewportHeight = $state(0);
  let viewportWidth = $state(0);
  const height = $derived(viewportWidth >= 900 ? Math.max(220, Math.min(480, Math.round(viewportHeight * 0.4))) : 220);
</script>

<svelte:window bind:innerHeight={viewportHeight} bind:innerWidth={viewportWidth} />

<Card title={t("guiding.graph.title", { unit: unit === "px" ? "px" : "″" })}>
  {#if history.data}
    <LineChart
      {summary}
      x={data.x}
      series={[
        { label: t("guiding.ra"), values: data.ra },
        { label: t("guiding.dec"), values: data.dec },
      ]}
      {height}
      yRange={limits}
      formatX={ago}
      formatY={value}
      emptyText={t("guiding.graph.empty")}
    />
    <div class="options">
      <Segmented
        label={t("guiding.graph.range")}
        bind:value={range}
        options={[
          { value: "60", label: "1 min" },
          { value: "120", label: "2 min" },
          { value: "600", label: "10 min" },
          { value: "0", label: t("guiding.graph.all") },
        ]}
      />
      <Segmented
        label={t("guiding.graph.scale")}
        bind:value={scale}
        options={[
          { value: "0", label: t("guiding.graph.auto") },
          { value: "1", label: "±1" },
          { value: "2", label: "±2" },
          { value: "4", label: "±4" },
          { value: "8", label: "±8" },
        ]}
      />
      {#if scaled}
        <Segmented
          label={t("guiding.graph.unit")}
          bind:value={wanted}
          options={[
            { value: "arcsec", label: "″" },
            { value: "px", label: "px" },
          ]}
        />
      {/if}
    </div>
  {:else if history.error}
    <ErrorState
      title={t("guiding.loadFailed")}
      message={problemText(history.error)}
      retryLabel={t("guiding.retry")}
      onretry={() => void history.reload()}
    />
  {:else}
    <Skeleton label={t("guiding.loading")} lines={5} />
  {/if}
</Card>

<style>
  .options {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-section);
    margin-top: var(--space-stack);
  }
</style>
