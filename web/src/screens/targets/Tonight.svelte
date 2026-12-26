<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* Twilight and Moon at the daemon's site, in the site's clock. */
  import { formatNumber } from "$core/format";
  import { locale, problemText, t } from "$core/i18n.svelte";
  import type { Resource } from "$core/resource.svelte";
  import { Card, ErrorState, Skeleton, Stat } from "$ui";
  import { clock, zonesDiffer, type Night } from "./logic";

  interface Props {
    night: Resource<Night>;
    zone: string | null;
    now: number;
    /** Name of the configured site, and whether it was never changed. */
    site: { name: string; isDefault: boolean } | null;
  }
  let { night, zone, now, site }: Props = $props();

  const data = $derived(night.data);
  const time = (iso: string | undefined) => (iso ? clock(Date.parse(iso), zone, locale.current) : null);
  const range = (from: string | undefined, to: string | undefined) =>
    from && to ? `${time(from)} – ${time(to)}` : null;
  const local = Intl.DateTimeFormat().resolvedOptions().timeZone;
  const foreign = $derived(zonesDiffer(zone, local, now));
</script>

<Card title={t("targets.tonight")}>
  {#if data}
    {#if site}
      <p>{t("targets.site", { name: site.name })}</p>
      {#if site.isDefault}
        <p class="warning">{t("targets.siteDefault")}</p>
        <a class="fs-link-row" href="#/system/site">{t("targets.siteSet")}</a>
      {/if}
    {/if}
    {#if foreign}<p class="zone">{t("targets.zone", { zone: zone ?? "" })}</p>{/if}
    <div class="stats">
      <Stat label={t("targets.sunset")} value={time(data.sunHorizon.falling[0])} missingText={t("targets.none")} />
      <Stat label={t("targets.sunrise")} value={time(data.sunHorizon.rising.at(-1))} missingText={t("targets.none")} />
      <Stat
        label={t("targets.dark")}
        value={data.darkWindows.length > 0 ? data.darkWindows.map((w) => range(w.start, w.end)).join(", ") : null}
        missingText={t("targets.noDark")}
      />
      <Stat
        label={t("targets.moonLit")}
        value={data.moon.illuminationFraction == null ? null : formatNumber(data.moon.illuminationFraction * 100, 0)}
        unit="%"
        missingText={t("targets.none")}
      />
    </div>
    <details>
      <summary>{t("targets.tonightMore")}</summary>
      <dl>
        <dt>{t("targets.civil")}</dt>
        <dd>{range(data.civil.falling[0], data.civil.rising.at(-1)) ?? t("targets.none")}</dd>
        <dt>{t("targets.nautical")}</dt>
        <dd>{range(data.nautical.falling[0], data.nautical.rising.at(-1)) ?? t("targets.none")}</dd>
        <dt>{t("targets.moonrise")}</dt>
        <dd>{time(data.moon.horizon.rising[0]) ?? t("targets.none")}</dd>
        <dt>{t("targets.moonset")}</dt>
        <dd>{time(data.moon.horizon.falling[0]) ?? t("targets.none")}</dd>
      </dl>
    </details>
  {:else if night.error}
    <ErrorState title={t("targets.tonightFailed")} message={problemText(night.error)} retryLabel={t("targets.retry")} onretry={() => void night.reload()} />
  {:else}
    <Skeleton label={t("targets.loading")} lines={3} />
  {/if}
</Card>

<style>
  .stats {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(8rem, 1fr));
    gap: var(--space-3);
  }
  .warning {
    color: var(--color-warning);
  }
  .zone {
    font-weight: var(--weight-strong);
  }
  p {
    overflow-wrap: anywhere;
  }
  a,
  dl {
    display: grid;
    grid-template-columns: auto 1fr;
    gap: var(--space-1) var(--space-3);
    margin: 0;
  }
  dd {
    margin: 0;
  }
</style>
