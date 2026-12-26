<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* The best objects of the coming night at the site. */
  import { api, unwrap } from "$core/api";
  import { formatNumber } from "$core/format";
  import { locale, problemText, t } from "$core/i18n.svelte";
  import { resource } from "$core/resource.svelte";
  import { ErrorState, List, Skeleton } from "$ui";
  import { clock, nightOver, type Site } from "../targets/logic";
  import { bestTonight, type DeepSky } from "./logic";
  import { lineOf, typeName } from "./names";

  interface Props {
    objects: readonly DeepSky[];
    site: Site;
    siteDefault: boolean;
    zone: string | null;
    selected: string | null;
    onpick: (object: DeepSky) => void;
  }
  let { objects, site, siteDefault, zone, selected, onpick }: Props = $props();

  const night = resource(async (signal) => {
    const data = await unwrap(api.GET("/night", { signal }));
    if (!nightOver(data, Date.now())) return data;
    const at = new Date(Date.parse(data.windowEnd) + 3_600_000).toISOString();
    return unwrap(api.GET("/night", { params: { query: { at } }, signal }));
  }, { topics: ["profile.activated", "settings.changed"] });
  const best = $derived(night.data ? bestTonight(objects, night.data, site) : null);
</script>

<div class="best">
  {#if siteDefault}
    <p>{t("atlas.best.noSite")}</p>
    <a class="fs-link-row" href="#/system/site">{t("targets.siteSet")}</a>
  {:else if best?.state === "ok"}
    <p class="note">{t(best.twilight ? "atlas.best.twilight" : "atlas.best.help")}</p>
    <List label={t("atlas.best")} items={best.items} key={(item) => item.object.id} {selected} onselect={(item) => onpick(item.object)}>
      {#snippet row(item)}
        <span class="name">{lineOf(item.object)}</span>
        <span class="meta">{t("atlas.best.row", { type: typeName(item.object.type), degrees: formatNumber(item.altitudeDeg, 0), time: clock(item.at, zone, locale.current) })}</span>
      {/snippet}
    </List>
  {:else if best}
    <p>{t(`atlas.best.${best.state}`)}</p>
  {:else if night.error}
    <ErrorState title={t("targets.tonightFailed")} message={problemText(night.error)} retryLabel={t("targets.retry")} onretry={() => void night.reload()} />
  {:else}
    <Skeleton label={t("targets.loading")} lines={6} />
  {/if}
</div>

<style>
  .best {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
  }
  .name {
    display: block;
    font-weight: var(--weight-strong);
  }
  .meta {
    display: block;
    font-size: var(--text-caption);
  }
  .note {
    font-size: var(--text-caption);
  }
</style>
