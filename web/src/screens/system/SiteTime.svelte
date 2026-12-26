<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import { ApiProblem, api, unwrap, type Schemas } from "$core/api";
  import { formatDateTime, formatNumber, formatTime } from "$core/format";
  import { t } from "$core/i18n.svelte";
  import { runJob } from "$core/jobs.svelte";
  import { resource } from "$core/resource.svelte";
  import { Button, Card, confirm } from "$ui";
  import { blocked, done, fail } from "./common";
  import Load from "./Load.svelte";
  import { missingRoute } from "./logic";

  const site = resource((signal) => unwrap(api.GET("/site", { signal })), {
    topics: ["settings.changed", "profile.activated"],
  });
  const time = resource(async (signal) => {
    const data = await unwrap(api.GET("/system/time", { signal }));
    return { ...data, readAt: Date.now() };
  });

  let now = $state(Date.now());
  $effect(() => {
    const clock = setInterval(() => (now = Date.now()), 1000);
    return () => clearInterval(clock);
  });
  /** Daemon minus this device, in seconds. */
  const skew = $derived(time.data ? (Date.parse(time.data.utc) - time.data.readAt) / 1000 : 0);

  let syncing = $state(false);
  let locating = $state(false);
  let message = $state("");

  // Browsers hand out positions only on HTTPS or on this computer itself.
  const secureContext = window.isSecureContext && "geolocation" in navigator;

  const ask = (title: string, text: string, confirmLabel: string) =>
    confirm({ title, message: text, confirmLabel, cancelLabel: t("system.cancel"), closeLabel: t("system.close"), danger: true });

  async function syncTime(force = false): Promise<void> {
    syncing = true;
    try {
      const result = await unwrap(
        api.POST("/system/time/sync", { body: { source: "client", utc: new Date().toISOString(), force } }),
      );
      done(
        result.applied === "none"
          ? t("system.time.unchanged")
          : t(`system.time.applied.${result.applied}`, { delta: formatNumber(result.deltaS, 1) }),
      );
      await time.reload();
    } catch (error) {
      if (error instanceof ApiProblem && error.reason === "time-sync-busy" && !force) {
        if (await ask(t("system.time.busyTitle"), t("system.time.busy"), t("system.time.force"))) return syncTime(true);
      } else if (error instanceof ApiProblem && missingRoute(error)) message = t("system.time.missing");
      else fail(error);
    } finally {
      syncing = false;
    }
  }

  function position(): Promise<GeolocationPosition> {
    return new Promise((resolve, reject) =>
      navigator.geolocation.getCurrentPosition(resolve, reject, { enableHighAccuracy: true, timeout: 30_000 }),
    );
  }

  async function takePosition(): Promise<void> {
    locating = true;
    message = "";
    try {
      let coords: GeolocationCoordinates;
      try {
        coords = (await position()).coords;
      } catch (error) {
        message = t(`system.site.geo.${(error as GeolocationPositionError).code}`);
        return;
      }
      await send(
        {
          source: "device",
          latitudeDeg: coords.latitude,
          longitudeDeg: coords.longitude,
          elevationM: coords.altitude,
        },
        false,
      );
    } finally {
      locating = false;
    }
  }

  async function send(body: Schemas["SiteSyncRequest"], confirmed: boolean): Promise<void> {
    const run = runJob(() => unwrap(api.POST("/site/sync", { body: { ...body, confirm: confirmed } })));
    try {
      const job = await run.done;
      const result = job.result as unknown as Schemas["SiteSyncResult"];
      done(
        result.changed
          ? t("system.site.changed", { distance: formatNumber(result.distanceKm, 1) })
          : t("system.site.unchanged"),
      );
      await site.reload();
    } catch (error) {
      const problem = error as ApiProblem;
      if (problem.reason === "site-far-move-unconfirmed" && !confirmed) {
        const text = t("system.site.farBody", {
          distance: problem.args?.distanceKm ?? "?",
          limit: problem.args?.limitKm ?? "?",
        });
        if (await ask(t("system.site.farTitle"), text, t("system.site.farApply"))) await send(body, true);
      } else if (missingRoute(problem)) message = t("system.site.missing");
      else fail(problem);
    }
  }
</script>

<div class="grid">
  <Card title={t("system.site.title")} level={3}>
    <Load res={site}>
      {#snippet children(data)}
        <dl>
          <dt>{t("system.field.siteName")}</dt>
          <dd>{data.name}</dd>
          <dt>{t("system.field.latitude")}</dt>
          <dd class="tabular">{formatNumber(data.latitudeDeg, 4)}</dd>
          <dt>{t("system.field.longitude")}</dt>
          <dd class="tabular">{formatNumber(data.longitudeDeg, 4)}</dd>
          <dt>{t("system.field.elevation")}</dt>
          <dd class="tabular">{formatNumber(data.elevationM, 0)}</dd>
        </dl>
      {/snippet}
    </Load>
    <Button
      variant="primary"
      busy={locating}
      disabledReason={blocked("admin") ?? (secureContext ? undefined : t("system.site.insecureShort"))}
      onclick={() => void takePosition()}
    >
      {t("system.site.take")}
    </Button>
    {#if !secureContext}<p class="muted">{t("system.site.insecure")}</p>{/if}
    <a href="#/system/settings">{t("system.site.edit")}</a>
  </Card>

  <Card title={t("system.time.title")} level={3}>
    <Load res={time}>
      {#snippet children(data)}
        <dl>
          <dt>{t("system.time.daemon")}</dt>
          <dd class="tabular">{formatTime(new Date(now + skew * 1000).toISOString())}</dd>
          <dt>{t("system.time.zone")}</dt>
          <dd>{data.timezone ?? "-"}</dd>
          <dt>{t("system.time.skew")}</dt>
          <dd class="tabular">{t("system.seconds", { value: formatNumber(skew, 1) })}</dd>
          {#if data.clockSource}
            <dt>{t("system.time.source")}</dt>
            <dd>{t(`system.time.clock.${data.clockSource}`)}</dd>
          {/if}
          {#if data.offsetS}
            <dt>{t("system.time.offset")}</dt>
            <dd class="tabular">{t("system.seconds", { value: formatNumber(data.offsetS, 1) })}</dd>
          {/if}
          {#if data.lastSyncAt}
            <dt>{t("system.time.lastSync")}</dt>
            <dd>{formatDateTime(data.lastSyncAt)}</dd>
          {/if}
        </dl>
      {/snippet}
    </Load>
    <Button busy={syncing} disabledReason={blocked("admin")} onclick={() => void syncTime()}>
      {t("system.time.take")}
    </Button>
    <p class="muted">{t("system.time.hint")}</p>
  </Card>
</div>
{#if message}<p class="problem" role="alert">{message}</p>{/if}

<style>
  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(min(100%, 20rem), 1fr));
    gap: var(--space-section);
    align-items: start;
  }

  dl {
    display: grid;
    grid-template-columns: auto minmax(0, 1fr);
    gap: var(--space-1) var(--space-3);
  }

  dd {
    overflow-wrap: anywhere;
  }

  dt,
  .muted {
    color: var(--color-ink-muted);
  }

  .problem {
    color: var(--color-danger);
    font-weight: var(--weight-strong);
  }

  a {
    display: inline-flex;
    align-items: center;
    min-height: var(--hit-min);
  }
</style>
