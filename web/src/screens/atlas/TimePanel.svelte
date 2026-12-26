<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* Date, time and speed of the shown sky, on the clock of the site. */
  import { untrack } from "svelte";
  import { t } from "$core/i18n.svelte";
  import { Button, Segmented, Select } from "$ui";
  import { fromWallClock, wallClock } from "./logic";
  import type { Sky } from "./sky.svelte";

  let { sky, zone }: { sky: Sky; zone: string | null } = $props();

  const HOUR = 3_600_000;
  const SPEEDS = [1, 60, 600, 3600, -600];
  const shown = $derived(wallClock(sky.time, zone));
  let speed = $state(untrack(() => String(sky.rate === 0 ? 1 : sky.rate)));

  function set(date: string, time: string) {
    const ms = fromWallClock(date, time, zone);
    if (ms !== null) sky.showTime(ms);
  }
  const step = (ms: number) => sky.showTime(sky.time + ms);
  const running = $derived(sky.rate !== 0);
</script>

<div class="time">
  <p>{t(sky.preview ? "atlas.time.preview" : "atlas.time.live")}</p>
  <div class="row">
    <label>
      <span>{t("atlas.time.date")}</span>
      <input class="fs-input" type="date" value={shown.date} onchange={(e) => set(e.currentTarget.value, shown.time)} />
    </label>
    <label>
      <span>{t("atlas.time.time")}</span>
      <input class="fs-input" type="time" value={shown.time} onchange={(e) => set(shown.date, e.currentTarget.value)} />
    </label>
  </div>
  <div class="row steps">
    <Button onclick={() => step(-24 * HOUR)}>{t("atlas.time.dayBack")}</Button>
    <Button onclick={() => step(-HOUR)}>{t("atlas.time.hourBack")}</Button>
    <Button onclick={() => step(HOUR)}>{t("atlas.time.hourOn")}</Button>
    <Button onclick={() => step(24 * HOUR)}>{t("atlas.time.dayOn")}</Button>
  </div>
  <Select
    label={t("atlas.time.speed")}
    bind:value={speed}
    placeholder=""
    closeLabel={t("targets.close")}
    emptyText=""
    options={SPEEDS.map((each) => ({ value: String(each), label: t(`atlas.time.speed.${each}`) }))}
    onchange={(value) => running && sky.setRate(Number(value))}
  />
  <div class="row">
    <Button icon={running ? "pause" : "play"} onclick={() => sky.setRate(running ? 0 : Number(speed))}>{t(running ? "atlas.time.pause" : "atlas.time.play")}</Button>
    <Button variant="primary" icon="clock" onclick={() => ((speed = "1"), sky.backToNow())}>{t("atlas.time.now")}</Button>
  </div>
  <Segmented
    label={t("atlas.look")}
    options={[
      { value: "0", label: t("atlas.north") },
      { value: "90", label: t("atlas.east") },
      { value: "180", label: t("atlas.south") },
      { value: "270", label: t("atlas.west") },
    ]}
    onchange={(azimuth) => sky.look(Number(azimuth), 25, 100)}
  />
  {#if zone}<p class="note">{t("targets.zone", { zone })}</p>{/if}
</div>

<style>
  .time {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
  }
  .row {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-2);
  }
  .row > :global(*) {
    flex: 1 1 7rem;
    min-width: 0;
  }
  .steps {
    display: grid;
    grid-template-columns: 1fr 1fr;
  }
  label span {
    display: block;
    margin-bottom: var(--space-1);
    font-weight: var(--weight-strong);
  }
  .note {
    font-size: var(--text-caption);
  }
</style>
