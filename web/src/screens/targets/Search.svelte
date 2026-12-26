<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* Catalogue search and filters, typed coordinates and the planetarium's selection. */
  import { untrack } from "svelte";
  import { api, unwrap, type Schemas } from "$core/api";
  import { formatDec, formatNumber, formatRa } from "$core/format";
  import { problemText, t } from "$core/i18n.svelte";
  import { resource } from "$core/resource.svelte";
  import { session } from "$core/session.svelte";
  import { Button, Card, ErrorState, List, NumberInput, Segmented, Select, Skeleton, Switch, TextInput } from "$ui";
  import { asks, debounced, parseDec, parsePair, parseRa, TYPES, type Position, type RaUnit, type SearchQuery } from "./logic";

  interface Props {
    selected: string | null;
    onobject: (object: Schemas["CatalogObjectDto"]) => void;
    onposition: (position: Position, name: string) => void;
  }
  let { selected, onobject, onposition }: Props = $props();

  const packs = resource((signal) => unwrap(api.GET("/catalog/packs", { signal })));
  const profile = resource((signal) => unwrap(api.GET("/profiles/active", { signal })), {
    topics: ["profile.activated", "settings.changed"],
  });
  const planetarium = $derived(
    (session.capabilities?.planetariumSources?.length ?? 0) > 0
      ? ((profile.data?.settings as { planetarium?: { preferred?: string | null } } | undefined)?.planetarium?.preferred ?? null)
      : null,
  );

  let query = $state<SearchQuery>({ text: "", type: "", maxMagnitude: null, maxSurfaceBrightness: null, constellation: "", tonight: false });
  let results = $state.raw<Schemas["CatalogObjectDto"][] | null>(null);
  let failure = $state("");
  let searching = $state(false);
  const search = debounced<SearchQuery, Schemas["CatalogObjectDto"][]>(
    (q, signal) =>
      unwrap(
        api.GET("/catalog/query", {
          params: {
            query: {
              limit: 50,
              ...(q.text.trim() ? { q: q.text.trim() } : {}),
              ...(q.type ? { objectType: q.type } : {}),
              ...(q.maxMagnitude !== null ? { maxMagnitude: q.maxMagnitude } : {}),
              ...(q.maxSurfaceBrightness !== null ? { maxSurfaceBrightness: q.maxSurfaceBrightness } : {}),
              ...(q.constellation.trim() ? { constellation: q.constellation.trim() } : {}),
              ...(q.tonight ? { visibleTonight: true } : {}),
            },
          },
          signal,
        }),
      ),
    (answer) => {
      searching = false;
      if ("value" in answer) {
        results = answer.value;
        failure = "";
      } else failure = problemText(answer.error);
    },
  );

  function run(now = false) {
    failure = "";
    if (!asks(query)) {
      search.cancel();
      searching = false;
      results = null;
      return;
    }
    searching = true;
    search.request({ ...query }, now);
  }
  $effect(() => {
    void [query.text, query.type, query.maxMagnitude, query.maxSurfaceBrightness, query.constellation, query.tonight];
    untrack(() => run());
  });
  $effect(() => search.cancel);

  const pair = $derived(parsePair(query.text));
  const noPacks = $derived(packs.data?.length === 0);

  let name = $state("");
  let ra = $state("");
  let dec = $state("");
  let unit = $state<RaUnit>("hours");
  let tried = $state(false);
  const raDeg = $derived(parseRa(ra, unit));
  const decDeg = $derived(parseDec(dec));

  function show(event: SubmitEvent) {
    event.preventDefault();
    tried = true;
    if (raDeg !== null && decDeg !== null) onposition({ raDeg, decDeg }, name.trim());
  }

  let importing = $state(false);
  let importFailure = $state("");
  async function fromPlanetarium() {
    importing = true;
    importFailure = "";
    try {
      const target = await unwrap(api.GET("/planetarium/target"));
      onposition(target.coordinates, target.name ?? "");
    } catch (error) {
      importFailure = problemText(error);
    } finally {
      importing = false;
    }
  }
</script>

<Card title={t("targets.find")}>
  <div class="find">
    <form
      role="search"
      onsubmit={(event) => {
        event.preventDefault();
        if (pair) onposition(pair, "");
        else run(true);
      }}
    >
      <TextInput label={t("targets.search")} type="search" bind:value={query.text} maxlength={100} />
    </form>
    {#if pair}
      <Button variant="primary" onclick={() => onposition(pair, "")}>{t("targets.useCoordinates", { ra: formatRa(pair.raDeg), dec: formatDec(pair.decDeg) })}</Button>
    {/if}

    {#if packs.error && !packs.data}
      <ErrorState title={t("targets.catalogFailed")} message={problemText(packs.error)} retryLabel={t("targets.retry")} onretry={() => void packs.reload()} />
    {:else if noPacks}
      <p class="notice">{t("targets.noCatalog")}</p>
    {:else}
      {#if failure}<p role="alert">{failure} <Button onclick={() => run(true)}>{t("targets.retry")}</Button></p>{/if}
      {#if searching}<Skeleton label={t("targets.searching")} lines={2} />{/if}
      {#if results}
        <p role="status" class="count">
          {results.length === 0 ? t("targets.noMatches") : results.length >= 50 ? t("targets.manyMatches") : t("targets.matches", { count: results.length })}
        </p>
        <div class="results">
          <List label={t("targets.results")} items={results} key={(o) => o.id} selected={selected} onselect={onobject}>
            {#snippet row(object)}
              <span class="name">{object.id}{object.name !== object.id ? `, ${object.name}` : ""}</span>
              <span class="meta">{object.objectType}{object.magnitude != null ? `, ${formatNumber(object.magnitude, 1)} mag` : ""}{query.maxSurfaceBrightness !== null && object.surfaceBrightness != null ? `, ${formatNumber(object.surfaceBrightness, 1)} mag/arcsec²` : ""}</span>
            {/snippet}
          </List>
        </div>
      {/if}
      <details>
        <summary>{t("targets.filters")}</summary>
        <div class="fields">
          <Select
            label={t("targets.type")}
            bind:value={query.type}
            placeholder={t("targets.typeAll")}
            closeLabel={t("targets.close")}
            emptyText={t("targets.noMatches")}
            options={[{ value: "", label: t("targets.typeAll") }, ...TYPES.map((value) => ({ value, label: t(`targets.type.${value}`) }))]}
          />
          <NumberInput label={t("targets.maxMagnitude")} bind:value={query.maxMagnitude} min={-30} max={30} unit="mag" invalidText={t("targets.invalidNumber")} />
          <NumberInput label={t("targets.maxSurface")} help={t("targets.maxSurfaceHelp")} bind:value={query.maxSurfaceBrightness} min={10} max={35} unit="mag/arcsec²" invalidText={t("targets.invalidNumber")} />
          <TextInput label={t("targets.constellation")} help={t("targets.constellationHelp")} bind:value={query.constellation} maxlength={3} />
          <Switch label={t("targets.tonightOnly")} bind:checked={query.tonight} />
          <p class="meta">{t("targets.tonightOnlyHelp")}</p>
        </div>
      </details>
    {/if}

    <details>
      <summary>{t("targets.enterCoordinates")}</summary>
      <form class="fields" onsubmit={show}>
        <TextInput label={t("targets.name")} bind:value={name} maxlength={100} />
        <Segmented
          label={t("targets.raUnit")}
          bind:value={unit}
          options={[{ value: "hours", label: t("targets.hours") }, { value: "degrees", label: t("targets.degrees") }]}
        />
        <TextInput label={t("targets.raLong")} bind:value={ra} placeholder={unit === "hours" ? "05 35 17.3" : "83.82"} {...tried && raDeg === null ? { error: t(`targets.raError.${unit}`) } : {}} />
        <TextInput label={t("targets.decLong")} bind:value={dec} placeholder="-05 23 28" {...tried && decDeg === null ? { error: t("targets.decError") } : {}} />
        <Button type="submit">{t("targets.showTarget")}</Button>
      </form>
    </details>

    {#if planetarium}
      <Button busy={importing} onclick={() => void fromPlanetarium()}>{t("targets.planetarium", { program: t(`targets.planetarium.${planetarium}`) })}</Button>
      {#if importFailure}<p role="alert">{importFailure}</p>{/if}
    {/if}

    {#if packs.data && packs.data.length > 0}
      <details class="credits">
        <summary>{t("targets.attribution")}</summary>
        {#each packs.data as pack (pack.id)}
          <p>{pack.attribution}</p>
        {/each}
      </details>
    {/if}
  </div>
</Card>

<style>
  .find,
  .fields {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
    min-width: 0;
  }
  .results {
    max-height: 26rem;
    overflow-y: auto;
  }
  .name {
    display: block;
    font-weight: var(--weight-strong);
  }
  .meta,
  .count,
  .credits {
    display: block;
    font-size: var(--text-caption);
  }
  p {
    overflow-wrap: anywhere;
  }
</style>
