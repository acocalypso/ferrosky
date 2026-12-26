<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* The chosen object: what it is, where it stands and what to do with it. */
  import { untrack } from "svelte";
  import { api, unwrap, type Schemas } from "$core/api";
  import { formatDec, formatNumber, formatRa } from "$core/format";
  import { locale, problemText, t } from "$core/i18n.svelte";
  import { navigate } from "$core/router.svelte";
  import { Button } from "$ui";
  import { saveTarget } from "../targets/actions";
  import { clock, type HorizonPoint } from "../targets/logic";
  import type { mountReadiness } from "../targets/readiness.svelte";
  import SequenceUse from "../targets/SequenceUse.svelte";
  import { always } from "./logic";
  import Move from "./Move.svelte";
  import { bodyKey, titleOf, typeName } from "./names";
  import type { Sky } from "./sky.svelte";

  interface Props {
    sky: Sky;
    ready: ReturnType<typeof mountReadiness>;
    horizon: readonly HorizonPoint[];
    zone: string | null;
    /** The site was never set, so heights and times are those of another place. */
    siteDefault: boolean;
    /** Whether the daemon knows an object by this number. */
    inCatalogue: (id: string) => boolean;
    onframe: () => void;
  }
  let { sky, ready, horizon, zone, siteDefault, inCatalogue, onframe }: Props = $props();

  const target = $derived(sky.selected);
  const position = $derived(target ? { raDeg: target.coordinates.raDeg, decDeg: target.coordinates.decDeg } : null);
  const names = $derived(target ? titleOf(target) : { title: "", number: "" });
  const catalogId = $derived(target?.id && inCatalogue(target.id) ? target.id : null);
  const name = $derived(names.title || (position ? `${formatRa(position.raDeg)} ${formatDec(position.decDeg)}` : ""));
  const at = $derived((void sky.time, position ? sky.horizontal(position) : null));
  const size = $derived(target?.shape?.majorArcmin ?? target?.shape?.diameterArcmin ?? target?.angularSizeArcMin?.major);
  const small = $derived(target?.shape?.minorArcmin ?? target?.angularSizeArcMin?.minor);

  let details = $state.raw<Schemas["CatalogObjectDto"] | null>(null);
  $effect(() => {
    const id = catalogId;
    details = null;
    if (!id) return;
    const controller = new AbortController();
    unwrap(api.GET("/catalog/objects/{id}", { params: { path: { id } }, signal: controller.signal })).then(
      (object) => (details = object),
      () => {}, // Only the constellation is missing then.
    );
    return () => controller.abort();
  });
  const constellation = $derived(details?.constellation ?? ((target as { con?: string } | null)?.con || null));

  let forecast = $state.raw<{ key: string; at: number; data: Schemas["CatalogVisibility"] } | null>(null);
  let failure = $state("");
  const key = $derived(position ? `${position.raDeg.toFixed(3)},${position.decDeg.toFixed(3)}` : "");
  // Rise and set are the next ones after the shown time: ask again when that has moved on.
  const half = $derived(Math.floor(sky.time / 1_800_000));
  $effect(() => {
    void [key, half];
    const place = untrack(() => position);
    if (!place) return;
    const [mine, ms] = [key, untrack(() => sky.time)];
    failure = "";
    const controller = new AbortController();
    const wait = setTimeout(() => {
      unwrap(
        api.GET("/sky/visibility", { params: { query: { ...place, at: new Date(ms).toISOString() } }, signal: controller.signal }),
      ).then(
        (data) => (forecast = { key: mine, at: ms, data }),
        (error: unknown) => {
          if (!controller.signal.aborted) failure = problemText(error);
        },
      );
    }, 300);
    return () => (clearTimeout(wait), controller.abort());
  });
  const shown = $derived(forecast?.key === key ? forecast.data : null);
  const constant = $derived(shown ? always(shown) : null);
  const when = (iso: string | null | undefined) => (iso ? clock(Date.parse(iso), zone, locale.current) : t("targets.none"));

  let saving = $state(false);
  async function save() {
    if (!position) return;
    saving = true;
    await saveTarget({ name, ...position, catalogId: catalogId ?? undefined });
    saving = false;
  }
  function openDetails() {
    if (!position) return;
    const query: Record<string, string> = catalogId ? { obj: catalogId } : { ra: String(position.raDeg), dec: String(position.decDeg), name };
    navigate(`/targets?${new URLSearchParams(query)}`);
  }
</script>

{#if target && position}
  <div class="object" data-testid="atlas-object">
    <p class="kind">
      {[names.number, typeName(target.objectType ?? target.type), constellation && t("atlas.inConstellation", { name: constellation })].filter(Boolean).join(", ")}
    </p>
    <Move {sky} {ready} {horizon} goal={{ ...position, name }} />
    <div class="actions">
      <Button icon="frame" onclick={onframe}>{t("atlas.frame")}</Button>
      <Button icon="info" onclick={openDetails}>{t("atlas.details")}</Button>
      <Button icon="plus" busy={saving} {...ready.writeReason ? { disabledReason: ready.writeReason } : {}} onclick={() => void save()}>{t("atlas.keep")}</Button>
    </div>
    <dl>
      {#if target.magnitude != null && Number.isFinite(target.magnitude)}
        <dt>{t("targets.magnitude")}</dt>
        <dd>{formatNumber(target.magnitude, 1)} mag</dd>
      {/if}
      {#if size}
        <dt>{t("targets.size")}</dt>
        <dd>{formatNumber(size, 1)}′{small && small !== size ? ` × ${formatNumber(small, 1)}′` : ""}</dd>
      {/if}
      <dt>{t("targets.ra")}</dt>
      <dd>{formatRa(position.raDeg)}</dd>
      <dt>{t("targets.dec")}</dt>
      <dd>{formatDec(position.decDeg)}</dd>
      {#if at}
        <dt>{t("atlas.altitude")}</dt>
        <dd>{formatNumber(at.altitudeDeg, 1)}°{at.altitudeDeg < 0 ? `, ${t("atlas.belowHorizon")}` : ""}</dd>
        <dt>{t("atlas.azimuth")}</dt>
        <dd>{formatNumber(at.azimuthDeg, 1)}°</dd>
      {/if}
      {#if constant}
        <dt>{t("atlas.visible")}</dt>
        <dd>{t(`atlas.${constant}`)}</dd>
      {:else if shown}
        <dt>{t("atlas.rise")}</dt>
        <dd>{when(shown.rise)}</dd>
      {/if}
      {#if shown && constant !== "never"}
        <dt>{t("targets.transit")}</dt>
        <dd>{when(shown.transit)}</dd>
      {/if}
      {#if shown && !constant}
        <dt>{t("atlas.set")}</dt>
        <dd>{when(shown.set)}</dd>
      {/if}
    </dl>
    {#if bodyKey(target.id) === "moon"}<p class="note">{t("atlas.moonMoves")}</p>{/if}
    {#if failure}<p role="alert">{failure}</p>{/if}
    {#if siteDefault}
      <p class="warning">{t("targets.siteDefault")}</p>
      <a class="fs-link-row" href="#/system/site">{t("targets.siteSet")}</a>
    {/if}
    <div class="actions"><SequenceUse {name} {...position} disabledReason={ready.writeReason} /></div>
  </div>
{/if}

<style>
  .object {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
    min-width: 0;
  }
  p {
    overflow-wrap: anywhere;
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-2);
  }
  .actions > :global(.fs-btn) {
    flex: 1 1 8rem;
  }
  dl {
    display: grid;
    grid-template-columns: auto 1fr;
    gap: var(--space-1) var(--space-3);
  }
  dd {
    font-variant-numeric: tabular-nums;
    font-weight: var(--weight-strong);
    overflow-wrap: anywhere;
  }
  .note {
    font-size: var(--text-caption);
  }
  .warning {
    color: var(--color-warning);
  }
</style>
