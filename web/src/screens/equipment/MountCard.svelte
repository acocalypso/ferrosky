<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import { untrack } from "svelte";
  import { api, unwrap, type Schemas } from "$core/api";
  import { jog, onConnection } from "$core/events";
  import { formatDec, formatDuration, formatNumber, formatRa } from "$core/format";
  import { problemText, t } from "$core/i18n.svelte";
  import type { Job } from "$core/jobs.svelte";
  import { Badge, Button, Card, DirectionPad, IconButton, NumberInput, Segmented, Stat, confirm } from "$ui";
  import DeviceName from "./DeviceName.svelte";
  import { Jogger } from "./jog";
  import { RATES, rateAvailable, rateDegS } from "./kinds";
  import { actions, blocked, fail, type MountState } from "./live.svelte";
  import Progress from "./Progress.svelte";
  import DeviceSettings from "./DeviceSettings.svelte";
  import MountTilt from "./MountTilt.svelte";

  interface Props {
    state: MountState;
    jobs: Job[];
    guiding: boolean;
    reload: () => void;
  }
  let { state: device, jobs, guiding, reload }: Props = $props();

  const act = actions(() => reload());
  const caps = $derived(device.capabilities);
  const status = $derived(device.status);
  const reason = $derived(blocked());
  const extra = $derived(reason ? { disabledReason: reason } : {});
  const position = $derived(status?.pointingKnown === false ? undefined : (status?.coordinatesJ2000 ?? status?.coordinates));
  /* What the mount still needs before it can find anything. */
  const need = $derived.by(() => {
    if (!status) return undefined;
    if (!status.pointingKnown && (!status.utc || !status.site)) return "timeAndSite";
    if (Math.abs(status.clockOffsetS ?? 0) > 60) return "clock";
    if ((status.siteOffsetKm ?? 0) > 1) return "site";
    return undefined;
  });
  function send(time: boolean, site: boolean) {
    void act.run("timeAndSite", () => unwrap(api.POST("/devices/mount/time-and-site", { body: { time, site } })));
  }
  function takeSite() {
    act.job("takeSite", () => unwrap(api.POST("/site/sync", { body: { source: "mount", confirm: true } })));
  }
  const mountJob = $derived(jobs.find((j) => j.resources.includes("mount")));

  const max = $derived(Math.max(0, ...(caps?.axisRatesDegS ?? []).map((r) => r.maxDegS)));
  const presets = $derived(RATES.map((multiple, index) => ({ multiple, index })).filter((p) => rateAvailable(p.multiple, max)));
  let chosen = $state("1");
  const preset = $derived(presets.find((p) => String(p.index) === chosen) ?? presets.at(-1));
  const canJog = $derived(Boolean(caps?.canMovePrimaryAxis || caps?.canMoveSecondaryAxis) && max > 0);

  /* Why a move ended against the user's wish; blocks the pad for a moment, which releases it. */
  let ended = $state("");
  let timer: ReturnType<typeof setTimeout> | undefined;
  function end(text: string) {
    ended = text;
    clearTimeout(timer);
    timer = setTimeout(() => (ended = ""), 5000);
  }

  function stopMount() {
    return unwrap(api.POST("/devices/mount/stop"));
  }
  const jogger = new Jogger({
    send: (direction, rate) => jog(direction, rate),
    refused: (error) => end(problemText(error)),
    stopLost: () => void stopMount().catch(fail),
  });

  const padReason = $derived(
    reason ??
      (ended ||
        (status?.atPark
          ? t("equipment.mountParked")
          : mountJob
            ? t("equipment.mountBusy")
            : guiding
              ? t("equipment.mountGuiding")
              : undefined)),
  );

  $effect(() => {
    const off = onConnection((connected) => {
      if (connected || !jogger.held) return;
      jogger.stop();
      untrack(() => end(t("equipment.offline")));
    });
    // A second finger (the global stop, for example) ends the hold, so no repeat follows it.
    const other = () => {
      if (!jogger.held) return;
      jogger.stop();
      end(t("equipment.jogInterrupted"));
    };
    window.addEventListener("pointerdown", other, true);
    return () => {
      window.removeEventListener("pointerdown", other, true);
      off();
      jogger.stop();
      clearTimeout(timer);
    };
  });

  function stop() {
    jogger.stop();
    void act.run("stop", stopMount);
  }

  async function ask(title: string, message: string, label: string) {
    return confirm({ title, message, confirmLabel: label, cancelLabel: t("equipment.keepPosition"), closeLabel: t("equipment.close") });
  }
  async function park() {
    if (!(await ask(t("equipment.parkQuestion"), t("equipment.parkDetail"), t("equipment.park")))) return;
    act.job("park", () => unwrap(api.POST("/devices/mount/park")));
  }
  async function home() {
    if (!(await ask(t("equipment.homeQuestion"), t("equipment.homeDetail"), t("equipment.home")))) return;
    act.job("home", () => unwrap(api.POST("/devices/mount/home")));
  }
  function unpark() {
    void act.run("unpark", () => unwrap(api.POST("/devices/mount/unpark")));
  }
  function track(mode: string) {
    void act.run("tracking", () => unwrap(api.PUT("/devices/mount/tracking", { body: { mode: mode as Schemas["TrackingModeDto"] } })));
  }

  /* The rates of a comet or asteroid are typed per hour and sent per second. */
  const MAX_RATE_PER_HOUR = 1800 * 3600;
  let cometRa = $state<number | null>(null);
  let cometDec = $state<number | null>(null);
  function offset(raPerHour: number, decPerHour: number) {
    void act.run("trackingOffset", () => unwrap(api.PUT("/devices/mount/tracking-offset", { body: { raArcsecPerS: raPerHour / 3600, decArcsecPerS: decPerHour / 3600 } })));
  }

  const moving = $derived(Boolean(status?.slewing || mountJob));
</script>

<Card title={t("equipment.kind.mount")}>
  <DeviceName kind="mount" device={device.device} />
  {#if status && caps}
    <div class="badges">
      {#if status.atPark}<Badge label={t("equipment.parked")} tone="warning" />{/if}
      {#if status.slewing}<Badge label={t("equipment.slewing")} tone="attention" />{/if}
      <Badge label={t(status.tracking ? "equipment.tracking" : "equipment.notTracking")} tone={status.tracking ? "success" : "neutral"} />
      {#if status.atHome}<Badge label={t("equipment.atHome")} />{/if}
    </div>

    {#if need}
      {const waiting = $derived(act.busy("timeAndSite"))}
      <div class="notice" role="status">
        {#if need === "timeAndSite"}
          <p>{t("equipment.mountNeedsTimeAndSite")}</p>
          <Button busy={waiting} {...extra} onclick={() => send(true, true)}>{t("equipment.sendTimeAndSite")}</Button>
        {:else if need === "clock"}
          <p>{t("equipment.mountWrongClock")}</p>
          <Button busy={waiting} {...extra} onclick={() => send(true, false)}>{t("equipment.sendTime")}</Button>
        {:else}
          <p>{t("equipment.mountWrongSite", { distance: formatNumber(status.siteOffsetKm ?? 0, 0) })}</p>
          <Button busy={waiting} {...extra} onclick={() => send(false, true)}>{t("equipment.sendSite")}</Button>
          <Button busy={act.busy("takeSite")} {...extra} onclick={takeSite}>{t("equipment.takeSite")}</Button>
        {/if}
      </div>
    {:else if status.pointingKnown === false}
      <p class="notice" role="status">{t(caps?.canSync === false ? "equipment.mountUnknownNoSync" : "equipment.mountUnknownPosition")}</p>
    {/if}

    <!-- Motion first: stop and the pad are what is needed at the telescope. -->
    {#if moving}
      <Progress label={t("equipment.moving")} fraction={mountJob?.progress.fraction} haltLabel={t("equipment.stopMount")} onhalt={stop} halting={act.busy("stop")} {reason} />
    {/if}
    {#if canJog}
      <Segmented label={t("equipment.rate")} value={String(preset?.index ?? "")} options={presets.map((p) => ({ value: String(p.index), label: p.multiple === null ? t("equipment.rateMax") : t("equipment.rateMultiple", { n: p.multiple }) }))} onchange={(v) => { jogger.stop(); chosen = v; }} />
      <DirectionPad
        label={t("equipment.pad")}
        labels={{ north: t("equipment.moveNorth"), south: t("equipment.moveSouth"), east: t("equipment.moveEast"), west: t("equipment.moveWest") }}
        marks={{ north: t("equipment.north"), south: t("equipment.south"), east: t("equipment.east"), west: t("equipment.west") }}
        {...padReason ? { disabledReason: padReason } : {}}
        onstart={(direction) => jogger.start(direction, rateDegS(preset?.multiple ?? null, max))}
        onstop={() => jogger.stop()}
      >
        {#snippet center()}<IconButton icon="stop" variant="danger" label={t("equipment.stopMount")} busy={act.busy("stop")} {...reason ? { disabledReason: reason } : {}} onclick={stop} />{/snippet}
      </DirectionPad>
    {:else}
      <p class="muted">{t(caps.canPulseGuide ? "equipment.pulseOnly" : "equipment.noManualMove")}</p>
      <Button variant="danger" icon="stop" block busy={act.busy("stop")} {...extra} onclick={stop}>{t("equipment.stopMount")}</Button>
    {/if}

    <div class="row">
      {#if status.atPark}
        {#if caps.canUnpark}<Button variant="primary" icon="play" busy={act.busy("unpark")} {...extra} onclick={unpark}>{t("equipment.unpark")}</Button>{/if}
      {:else if caps.canPark}
        <Button icon="park" busy={act.busy("park")} {...extra} onclick={park}>{t("equipment.park")}</Button>
      {/if}
      {#if caps.canFindHome}<Button icon="home" busy={act.busy("home")} disabled={status.atPark} {...extra} onclick={home}>{t("equipment.home")}</Button>{/if}
    </div>

    {#if caps.canSetTracking}
      <Segmented label={t("equipment.trackingMode")} value={status.tracking ? status.trackingMode : "stopped"} options={caps.trackingModes.map((mode) => ({ value: mode, label: t(`equipment.mode.${mode}`) }))} disabled={status.atPark} {...extra} onchange={track} />
    {/if}

    {#if caps.canSetTrackingOffset}
      {const range = $derived(t("equipment.range", { min: -MAX_RATE_PER_HOUR, max: MAX_RATE_PER_HOUR }))}
      <section class="comet" aria-label={t("equipment.comet")}>
        <h3>{t("equipment.comet")}</h3>
        {#if status.trackingOffset}
          <p role="status">{t("equipment.cometActive", { ra: formatNumber(status.trackingOffset.raArcsecPerS * 3600, 1), dec: formatNumber(status.trackingOffset.decArcsecPerS * 3600, 1) })}</p>
        {/if}
        <NumberInput label={t("equipment.cometRa")} unit={t("equipment.cometUnit")} bind:value={cometRa} min={-MAX_RATE_PER_HOUR} max={MAX_RATE_PER_HOUR} invalidText={t("equipment.invalidNumber")} rangeText={range} help={t("equipment.cometHelp")} {...extra} />
        <NumberInput label={t("equipment.cometDec")} unit={t("equipment.cometUnit")} bind:value={cometDec} min={-MAX_RATE_PER_HOUR} max={MAX_RATE_PER_HOUR} invalidText={t("equipment.invalidNumber")} rangeText={range} {...extra} />
        <div class="row">
          <Button checks busy={act.busy("trackingOffset")} disabled={status.atPark || (cometRa === null && cometDec === null)} {...extra} onclick={() => offset(cometRa ?? 0, cometDec ?? 0)}>{t("equipment.cometSet")}</Button>
          {#if status.trackingOffset}<Button {...extra} onclick={() => offset(0, 0)}>{t("equipment.cometStop")}</Button>{/if}
        </div>
      </section>
    {/if}

    <MountTilt {act} azimuth={status.azDeg} reason={padReason} />

    <div class="stats">
      <Stat label={t("equipment.ra")} value={position ? formatRa(position.raDeg) : null} missingText={t("equipment.noValue")} />
      <Stat label={t("equipment.dec")} value={position ? formatDec(position.decDeg) : null} missingText={t("equipment.noValue")} />
      <Stat label={t("equipment.alt")} value={status.altDeg == null ? null : formatNumber(status.altDeg, 1)} unit="°" missingText={t("equipment.noValue")} />
      <Stat label={t("equipment.az")} value={status.azDeg == null ? null : formatNumber(status.azDeg, 1)} unit="°" missingText={t("equipment.noValue")} />
      <Stat label={t("equipment.pierSide")} value={t(`equipment.pier.${status.pierSide}`)} />
      {#if status.timeToFlipS != null}<Stat label={t("equipment.timeToFlip")} value={formatDuration(status.timeToFlipS)} />{/if}
    </div>
  {:else}
    <p>{t("equipment.waiting")}</p>
  {/if}
  <DeviceSettings kind="mount" />
</Card>

<style>
  .muted {
    color: var(--color-ink-muted);
    overflow-wrap: anywhere;
  }
  .stats {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(min(100%, 11.5rem), 1fr));
    gap: var(--space-3);
  }
  .notice {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-2);
    padding: var(--space-3);
    border: 1px solid var(--color-warning);
    border-radius: var(--radius-control);
  }
  .comet {
    display: flex;
    flex-direction: column;
    gap: var(--space-2);
  }
  .badges,
  .row {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-2);
  }
  .row > :global(.fs-btn) {
    flex: 1 1 10rem;
  }
</style>
