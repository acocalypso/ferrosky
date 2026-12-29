<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /*
   * Celestia Atlas: the sky of the site with the telescope, the camera's field and what to do
   * next. The data come from the daemon and stay in the browser.
   */
  import {
    composeStarCatalog,
    deepSkyCatalogueGroupKeys,
    deepSkyObjectTypeKey,
    STAR_CATALOGUE_BITS,
    starCatalogueMask,
    type DeepSkyCatalogueObject,
    type SelectedTarget,
    type StarCatalogueGroup,
    type StarCatalogueObject,
  } from "@acocalypso/celestia-atlas";
  import { tick, untrack } from "svelte";
  import { api, unwrap } from "$core/api";
  import { formatDateTime } from "$core/format";
  import { problemText, t } from "$core/i18n.svelte";
  import { canPoint, followDevice, smoother, type Pointing } from "$core/pointing";
  import { resource } from "$core/resource.svelte";
  import { navigate, route } from "$core/router.svelte";
  import { isDefaultSite } from "$core/site";
  import { Button, ErrorState, IconButton, ProgressBar, toast } from "$ui";
  import type { IconName } from "$ui";
  import { theme } from "../../shell/theme.svelte";
  import { separationDeg, type Position, type Site } from "../targets/logic";
  import MotionPanel from "../targets/MotionPanel.svelte";
  import { mountReadiness } from "../targets/readiness.svelte";
  import BestPanel from "./BestPanel.svelte";
  import { landscapeUrl, surveyUrl } from "./bridge";
  import { loadLayer, type Layer } from "./data";
  import FindPanel from "./FindPanel.svelte";
  import { createFrame } from "./frame.svelte";
  import FramePanel from "./FramePanel.svelte";
  import LayersPanel from "./LayersPanel.svelte";
  import { autoStarLimit, facets, lineFigures, type DeepSky, type Lines } from "./logic";
  import { titleOf, typeName } from "./names";
  import ObjectPanel from "./ObjectPanel.svelte";
  import Overlay from "./Overlay.svelte";
  import { atlasSettings, surveyChoice } from "./settings.svelte";
  import { createSky, type Sky } from "./sky.svelte";
  import TimePanel from "./TimePanel.svelte";

  type Panel = "find" | "best" | "object" | "frame" | "layers" | "time";

  const settings = atlasSettings();
  const ready = mountReadiness();
  const siteData = resource((signal) => unwrap(api.GET("/site", { signal })), {
    topics: ["profile.activated", "settings.changed"],
  });
  const clockData = resource(async (signal) => {
    const before = Date.now();
    const answer = await unwrap(api.GET("/system/time", { signal }));
    return { zone: answer.timezone ?? null, offsetMs: Date.parse(answer.utc) - (before + Date.now()) / 2 };
  });
  const packs = resource((signal) => unwrap(api.GET("/catalog/packs", { signal })));
  const surveys = resource((signal) => unwrap(api.GET("/surveys/sources", { signal })));
  const landscapes = resource((signal) => unwrap(api.GET("/landscapes", { signal })));

  const zone = $derived(clockData.data?.zone ?? null);
  const siteDefault = $derived(Boolean(siteData.data && isDefaultSite(siteData.data)));
  const site = $derived<Site>({
    latitudeDeg: siteData.data?.latitudeDeg ?? 0,
    longitudeDeg: siteData.data?.longitudeDeg ?? 0,
    horizon: siteData.data?.horizon ?? [],
  });
  const observer = $derived({ latitudeDeg: site.latitudeDeg, longitudeDeg: site.longitudeDeg, elevationM: siteData.data?.elevationM ?? 0 });

  // ---- Data ----

  interface Data {
    objects: DeepSkyCatalogueObject[];
    stars: StarCatalogueObject[];
    lines: Lines;
  }
  let data = $state.raw<Data | null>(null);
  let loaded = $state(0);
  let failure = $state("");
  const WANTED = ["dso", "hyg", "western-constellations"];
  const parts = $derived((packs.data ?? []).filter((pack) => WANTED.includes(pack.id)));

  let loading: AbortController | null = null;
  async function load() {
    loading?.abort();
    const mine = (loading = new AbortController());
    failure = "";
    loaded = 0;
    try {
      const layers = new Map<string, Layer>();
      // One after the other: a Raspberry Pi writes each as one large answer.
      for (const pack of parts) {
        layers.set(pack.id, await loadLayer(pack, mine.signal));
        if (mine.signal.aborted) return;
        loaded++;
      }
      const hyg = (layers.get("hyg")?.objects ?? []) as Partial<StarCatalogueObject>[];
      data = {
        objects: (layers.get("dso")?.objects ?? []) as unknown as DeepSkyCatalogueObject[],
        stars: composeStarCatalog({ hyg }),
        lines: lineFigures(layers.get("western-constellations")?.objects ?? []),
      };
    } catch (error) {
      if (!mine.signal.aborted) failure = problemText(error);
    }
  }
  $effect(() => {
    if (packs.data && !untrack(() => data)) untrack(() => void load());
    return () => loading?.abort();
  });
  const firstError = $derived(
    failure ||
      [packs, siteData, clockData].map((each) => (each.data === undefined && each.error ? problemText(each.error) : "")).find(Boolean) ||
      "",
  );
  function retry() {
    for (const each of [packs, siteData, clockData]) if (each.data === undefined) void each.reload();
    if (packs.data) void load();
  }

  const byId = $derived(new Map((data?.objects ?? []).map((object) => [object.id, object])));
  const inCatalogue = (id: string) => byId.has(id);
  const deepSky = $derived((data?.objects ?? []) as unknown as DeepSky[]);
  const types = $derived(facets(deepSky, (o) => [deepSkyObjectTypeKey(o)], (o) => typeName(o.type)));
  const SOURCES: Record<string, string> = { openngc: "OpenNGC", messier: "Messier" };
  const sources = $derived(facets(deepSky, deepSkyCatalogueGroupKeys, (_, key) => SOURCES[key] ?? key));
  const GROUPS = Object.entries(STAR_CATALOGUE_BITS) as [StarCatalogueGroup, number][];
  const starGroups = $derived(
    facets(
      data?.stars ?? [],
      (star) => GROUPS.filter(([, bit]) => starCatalogueMask(star) & bit).map(([key]) => key),
      (_, key) => t(`atlas.stars.${key}`),
    ),
  );

  // ---- The map ----

  let host: HTMLDivElement | undefined = $state();
  let sky = $state.raw<Sky | null>(null);
  let broken = $state("");
  const frame = createFrame(() => sky, settings);

  $effect(() => {
    const [element, content] = [host, data];
    if (!element || !content || !siteData.data || !clockData.data) return;
    return untrack(() => {
      try {
        const made = createSky(element, {
          catalog: content.objects,
          stars: content.stars,
          constellations: content.lines,
          observer,
          clockOffsetMs: clockData.data?.offsetMs ?? 0,
        });
        sky = made;
        return () => {
          sky = null;
          made.destroy();
        };
      } catch (error) {
        broken = error instanceof Error ? error.message : String(error);
        return undefined;
      }
    });
  });
  $effect(() => {
    const [place, offset] = [observer, clockData.data?.offsetMs ?? 0];
    if (sky) untrack(() => sky?.setPlace(place, offset));
  });
  $effect(() => sky?.setCamera(frame.camera?.diagonalDeg ?? null));

  const mountAt = $derived.by(() => {
    const at = ready.state.connected ? ready.mount?.status?.coordinatesJ2000 : null;
    return at ? { raDeg: at.raDeg, decDeg: at.decDeg } : null;
  });
  $effect(() => {
    const [at, stale] = [mountAt, ready.stale];
    if (sky) untrack(() => sky?.setMount(at, stale));
  });

  const starLimit = $derived(settings.starLimit ?? autoStarLimit(sky?.view.fovDeg ?? 60));
  $effect(() => {
    sky?.viewer.setDisplayOptions({
      azimuthalGrid: settings.azimuthalGrid,
      grid: settings.grid,
      meridian: settings.meridian,
      ecliptic: settings.ecliptic,
      cardinals: settings.cardinals,
      atmosphere: settings.atmosphere,
      milkyWay: settings.milkyWay,
      constellations: settings.constellations,
      labels: settings.labels,
      deepSkyObjects: settings.deepSkyObjects,
      solarSystem: settings.solarSystem,
      comets: settings.comets,
      skySurvey: settings.skySurvey,
      hideBelowHorizon: settings.hideBelowHorizon,
      deepSkyObjectTypes: settings.types && [...settings.types],
      deepSkyCatalogueGroups: settings.sources && [...settings.sources],
      starCatalogueGroups: settings.starGroups && ([...settings.starGroups] as StarCatalogueGroup[]),
      galaxyMagnitudeLimit: settings.galaxyLimit ?? 30,
      deepSkyMagnitudeLimit: settings.deepSkyLimit ?? 30,
      starMagnitudeLimit: starLimit,
      nightMode: theme.current === "night",
    });
  });
  $effect(() => sky?.viewer.setCoordinateMode(settings.horizontal ? "horizontal" : "equatorial"));
  const landscape = $derived(
    settings.landscape !== "plain" && settings.landscape !== "site" && landscapes.data?.includes(settings.landscape) ? settings.landscape : null,
  );
  $effect(() => {
    const id = landscape;
    // The daemon may replace the own panorama under the same name.
    void sky?.viewer.setLandscape(id === null ? null : { key: id, url: landscapeUrl(id) });
  });
  $effect(() => {
    const points = settings.landscape === "plain" ? [] : site.horizon;
    // The viewer expects the points by azimuth; a profile may hold them in any order.
    const sorted = points.map((p) => ({ azimuthDeg: p.azimuthDeg ?? 0, altitudeDeg: p.altitudeDeg ?? 0 })).sort((a, b) => a.azimuthDeg - b.azimuthDeg);
    sky?.viewer.setHorizon(sorted);
  });

  let choice = $state(surveyChoice.read());
  const survey = $derived(surveys.data?.find((each) => each.id === choice) ?? surveys.data?.[0]);
  $effect(() => {
    sky?.viewer.setSkySurvey(
      survey
        ? { key: survey.id, label: survey.name, url: surveyUrl(survey.id), frame: "ICRS", minOrder: 3, maxOrder: survey.maxOrder, tileWidth: survey.tileWidth, format: "jpg", attribution: "" }
        : null,
    );
  });
  let surveyState = $state<"off" | "shown" | "down">("off");
  $effect(() => {
    if (!sky) return;
    void sky.time;
    const now = untrack(() => sky?.viewer.getState().skySurvey);
    surveyState = !now?.active && !now?.failedTiles ? "off" : now.loadedTiles === 0 && now.failedTiles > 0 ? "down" : now.loadedTiles > 0 ? "shown" : "off";
  });

  let cometDate = $state<string | null>(null);
  $effect(() => {
    const map = sky;
    if (!map || !settings.comets) return;
    let current = true;
    import("@acocalypso/celestia-atlas/comet-data").then(
      (module) => {
        if (!current) return;
        const { objects } = module.default as unknown as { objects: Parameters<typeof map.viewer.setCometElements>[0] };
        map.viewer.setCometElements(objects);
        cometDate = objects.reduce((newest, each) => ((each.epochDate ?? "") > newest ? (each.epochDate ?? "") : newest), "");
      },
      () => toast({ tone: "danger", text: t("atlas.comets.failed") }),
    );
    return () => (current = false);
  });

  // ---- Panels ----

  let panel = $state<Panel | null>(null);
  let panelElement: HTMLElement | undefined = $state();
  let opener: Element | null = null;
  async function open(next: Panel) {
    if (panel === next) return close();
    opener = document.activeElement;
    panel = next;
    await tick();
    (panelElement?.querySelector<HTMLElement>("input[type=search]") ?? panelElement?.querySelector<HTMLElement>("h2"))?.focus({ preventScroll: true });
  }
  function close() {
    if (panel === "frame" && frame.moving) frame.restore();
    panel = null;
    if (opener instanceof HTMLElement && opener.isConnected) opener.focus({ preventScroll: true });
    else host?.focus({ preventScroll: true });
  }
  const panelTitle = $derived.by(() => {
    if (panel !== "object") return panel ? t(`atlas.${panel}`) : "";
    const chosen = sky?.selected;
    return (chosen && titleOf(chosen).title) || t("atlas.object");
  });

  $effect(() => {
    const chosen = sky?.selected;
    if (!chosen) return;
    untrack(() => {
      if (frame.editing) return;
      frame.follow();
      if (panel !== "frame") panel = "object";
    });
  });
  $effect(() => {
    if (!sky) return;
    const editable = panel === "frame" && (frame.moving || frame.editing !== null);
    sky.onhold = editable ? (position) => frame.place(position) : null;
  });

  function pick(target: SelectedTarget | DeepSky) {
    stopPointing();
    const object = target as SelectedTarget;
    sky?.show(object, object.shape?.majorArcmin ?? null);
    panel = "object";
  }
  function goTo(position: Position, name = "") {
    stopPointing();
    sky?.show({ id: `place:${position.raDeg},${position.decDeg}`, name, coordinates: { ...position, frame: "J2000" } } as SelectedTarget, null);
  }

  // The address names a target or a step of the sequence, once.
  $effect(() => {
    const query = route.query;
    if (!sky || query.size === 0 || route.segments[0] !== "atlas") return;
    untrack(() => arrive(query));
  });
  function arrive(query: URLSearchParams) {
    navigate("/atlas", { replace: true });
    const node = query.get("seq");
    if (node) {
      frame.edit(node, AbortSignal.timeout(30_000)).then(
        (problem) => {
          if (problem) return toast({ tone: "warning", text: t(`atlas.sequence.${problem}`) });
          panel = "frame";
          frame.fit();
        },
        (error: unknown) => toast({ tone: "danger", text: problemText(error) }),
      );
      return;
    }
    const number = (key: string) => Number(query.get(key) || NaN);
    const [raDeg, decDeg, rotation] = [number("ra"), number("dec"), number("rot")];
    const at = raDeg >= 0 && raDeg < 360 && Math.abs(decDeg) <= 90 ? { raDeg, decDeg } : null;
    const object = byId.get(query.get("obj") ?? "");
    if (frame.editing) frame.stopEditing();
    // A saved copy may lie beside its object, like the panel of a mosaic.
    if (object && (!at || separationDeg(object, at) < 0.05)) pick(object as unknown as SelectedTarget);
    else if (at) goTo(at, query.get("name") ?? "");
    else return void toast({ tone: "warning", text: t("atlas.noCoordinates", { name: query.get("name") ?? query.get("obj") ?? "" }) });
    if (rotation >= 0 && rotation < 360) settings.rotation = rotation;
  }

  // ---- Pointing the phone at the sky ----

  let endPointing = $state.raw<(() => void) | null>(null);
  let pointed = $state.raw<Pointing | null>(null);
  function stopPointing() {
    endPointing?.();
    endPointing = null;
    pointed = null;
  }
  function startPointing() {
    const map = sky;
    if (!map) return;
    if (siteDefault) return void toast({ tone: "warning", text: t("atlas.pointing.site") });
    map.follow(false);
    if (map.preview) map.backToNow();
    const smooth = smoother();
    let last = 0;
    endPointing = followDevice(
      observer,
      (raw) => {
        const next = smooth(raw);
        // 30 pictures a second are enough for a hand.
        if (performance.now() - last < 32) return;
        last = performance.now();
        pointed = next;
        map.look(next.azimuthDeg, Math.max(-89, Math.min(89, next.altitudeDeg)));
      },
      (problem) => {
        stopPointing();
        toast({ tone: "warning", text: t(`atlas.pointing.${problem}`) });
      },
    );
  }
  $effect(() => {
    if (sky) sky.onpan = stopPointing;
    return stopPointing;
  });

  function follow() {
    stopPointing();
    sky?.follow(!sky.following);
  }
  function showMount() {
    stopPointing();
    sky?.follow(false);
    if (mountAt) sky?.lookAt(mountAt);
  }

  function keys(event: KeyboardEvent) {
    if (!sky || event.altKey || event.ctrlKey || event.metaKey) return;
    const step = event.shiftKey ? 160 : 48;
    const moves: Record<string, () => void> = {
      ArrowLeft: () => sky?.pan(-step, 0),
      ArrowRight: () => sky?.pan(step, 0),
      ArrowUp: () => sky?.pan(0, -step),
      ArrowDown: () => sky?.pan(0, step),
      "+": () => sky?.zoom(1 / 1.4),
      "=": () => sky?.zoom(1 / 1.4),
      "-": () => sky?.zoom(1.4),
      Enter: () => sky?.pick(),
    };
    const move = moves[event.key];
    if (!move) return;
    event.preventDefault();
    move();
  }

  interface Tool {
    icon: IconName;
    label: string;
    pressed: boolean;
    run: () => void;
  }
  const tools = $derived<Tool[]>([
    { icon: "search", label: t("atlas.find"), pressed: panel === "find", run: () => void open("find") },
    { icon: "star", label: t("atlas.best"), pressed: panel === "best", run: () => void open("best") },
    { icon: "frame", label: t("atlas.frame"), pressed: panel === "frame", run: () => void open("frame") },
    { icon: "layers", label: t("atlas.layers"), pressed: panel === "layers", run: () => void open("layers") },
    { icon: "clock", label: t("atlas.time"), pressed: panel === "time", run: () => void open("time") },
    ...(mountAt
      ? ([
          { icon: "mount", label: t("atlas.showMount"), pressed: false, run: showMount },
          { icon: "follow", label: t("atlas.followMount"), pressed: sky?.following === true, run: follow },
        ] satisfies Tool[])
      : []),
    ...(canPoint() ? [{ icon: "compass", label: t("atlas.pointing"), pressed: endPointing !== null, run: () => (endPointing ? stopPointing() : startPointing()) } satisfies Tool] : []),
  ]);
  const framed = $derived(settings.showField && (panel === "frame" || Boolean(sky?.selected) || frame.editing !== null));
  const closedName = $derived(panel === null && sky?.selected ? titleOf(sky.selected).title || t("atlas.object") : "");
</script>

<svelte:window
  onkeydown={(event) => {
    if (event.key === "Escape" && panel && !event.defaultPrevented && !document.querySelector("dialog[open]")) close();
  }}
/>

<div class={["atlas", { night: theme.current === "night" }]}>
  <div class="map">
    <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
    <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
    <div class="host" bind:this={host} role="application" aria-label={t("atlas.map")} tabindex="0" onkeydown={keys} data-testid="atlas-map"></div>
    {#if sky}
      {#if framed}
        <Overlay {sky} {frame} {settings} cross={panel === "frame"} />
      {/if}
      <div class="tools" role="toolbar" aria-label={t("atlas.tools")}>
        {#each tools as tool (tool.icon)}
          <IconButton icon={tool.icon} label={tool.label} pressed={tool.pressed} onclick={tool.run} />
        {/each}
      </div>
      <div class="zoom">
        <IconButton icon="plus" label={t("targets.zoomIn")} onclick={() => sky?.zoom(1 / 1.6)} />
        <IconButton icon="minus" label={t("targets.zoomOut")} onclick={() => sky?.zoom(1.6)} />
      </div>
      <div class="notes">
        <MotionPanel disabledReason={ready.writeReason} />
        {#if endPointing}
          <p class="note" role="status">
            {t("atlas.pointing.on")}
            {#if pointed && pointed.accuracyDeg !== null && pointed.accuracyDeg > 20}{t("atlas.pointing.inaccurate")}{:else if pointed && !pointed.trueNorth}{t("atlas.pointing.magnetic")}{/if}
          </p>
        {/if}
        {#if sky.preview}
          <div class="note preview">
            <span>{t("atlas.simulation", { time: formatDateTime(new Date(sky.time).toISOString(), zone) })}</span>
            <Button onclick={() => sky?.backToNow()}>{t("atlas.time.now")}</Button>
          </div>
        {/if}
        {#if closedName}
          <Button icon="chevron-up" onclick={() => void open("object")}>{closedName}</Button>
        {/if}
        {#if settings.skySurvey && survey && surveyState === "shown"}
          <p class="credit">{survey.name}: {survey.attribution}</p>
        {:else if settings.skySurvey && survey && surveyState === "down"}
          <p class="note" role="status">{t("atlas.survey.down", { survey: survey.name })}</p>
        {/if}
      </div>
    {:else}
      <div class="wait">
        {#if broken}
          <ErrorState title={t("atlas.broken")} message={broken} />
        {:else if firstError}
          <ErrorState title={t("atlas.failed")} message={firstError} retryLabel={t("targets.retry")} onretry={retry} />
        {:else}
          <ProgressBar
            label={t("atlas.loading")}
            value={parts.length ? loaded / parts.length : null}
            {...parts.length ? { valueText: t("atlas.loadingPart", { n: Math.min(loaded + 1, parts.length), total: parts.length }) } : {}}
          />
          <p>{t("atlas.loadingOnce")}</p>
        {/if}
      </div>
    {/if}
  </div>
  {#if sky && panel}
    <section class="panel" aria-label={panelTitle} bind:this={panelElement}>
      <header>
        <h2 tabindex="-1">{panelTitle}</h2>
        <IconButton icon="close" variant="ghost" label={t("targets.close")} onclick={close} />
      </header>
      <div class="content">
        {#if panel === "find"}
          <FindPanel {sky} onpick={pick} onplace={(position) => goTo(position)} />
        {:else if panel === "best"}
          <BestPanel objects={deepSky} {site} {siteDefault} {zone} selected={sky.selected?.id ?? null} onpick={pick} />
        {:else if panel === "object"}
          <ObjectPanel {sky} {ready} horizon={site.horizon} {zone} {siteDefault} {inCatalogue} onframe={() => (panel = "frame")} />
        {:else if panel === "frame"}
          <FramePanel {sky} {frame} {settings} {ready} horizon={site.horizon} {inCatalogue} />
        {:else if panel === "time"}
          <TimePanel {sky} {zone} />
        {:else}
          <LayersPanel
            {settings}
            {types}
            {sources}
            {starGroups}
            surveys={surveys.data ?? []}
            {survey}
            landscapes={landscapes.data ?? []}
            hasLines={(data?.lines.constellations.length ?? 0) > 0}
            hasHorizon={site.horizon.length > 0}
            credits={parts.map((pack) => `${pack.attribution}${pack.license ? `, ${pack.license}` : ""}`)}
            {cometDate}
            onsurvey={(id) => {
              choice = id;
              surveyChoice.write(id);
            }}
          />
        {/if}
      </div>
    </section>
  {/if}
</div>

<style>
  .atlas {
    flex: 1 1 0;
    min-height: 0;
    display: flex;
    flex-direction: column;
    background: #03060d;
  }
  .map {
    position: relative;
    flex: 1 1 0;
    min-width: 0;
    min-height: 0;
    overflow: hidden;
  }
  .host {
    position: absolute !important;
    inset: 0;
    touch-action: none;
    user-select: none;
    -webkit-user-select: none;
    -webkit-touch-callout: none;
  }
  .host:focus-visible {
    outline-offset: calc(-1 * var(--stroke-focus));
  }
  /*
   * At night only red reaches the eye (see base.css), and a blue mark would vanish. In grey every
   * mark keeps its brightness.
   */
  .night .host :global(canvas) {
    filter: grayscale(1) brightness(1.5);
  }
  .tools,
  .zoom {
    position: absolute;
    display: flex;
    gap: var(--space-1);
  }
  .tools {
    top: var(--space-2);
    left: var(--space-2);
    max-width: calc(100% - 2 * var(--space-2));
    flex-wrap: wrap;
  }
  .zoom {
    right: var(--space-2);
    bottom: var(--space-2);
    flex-direction: column;
  }
  .notes {
    position: absolute;
    left: var(--space-2);
    bottom: var(--space-2);
    right: calc(var(--hit-min) + 2 * var(--space-2));
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: var(--space-2);
    pointer-events: none;
  }
  .notes > :global(*) {
    pointer-events: auto;
    max-width: 30rem;
  }
  .note,
  .credit {
    padding: var(--space-1) var(--space-2);
    border-radius: var(--radius-control);
    background: var(--color-surface);
    font-size: var(--text-caption);
    overflow-wrap: anywhere;
  }
  .credit {
    pointer-events: none;
  }
  .preview {
    display: flex;
    align-items: center;
    gap: var(--space-2);
  }
  .wait {
    position: absolute;
    inset: 0;
    display: flex;
    flex-direction: column;
    justify-content: center;
    gap: var(--space-3);
    padding: var(--space-5);
    background: var(--color-ground);
  }
  .wait > :global(*) {
    width: min(100%, 28rem);
    margin-inline: auto;
  }
  .panel {
    flex: none;
    display: flex;
    flex-direction: column;
    height: min(52%, 30rem);
    background: var(--color-surface);
    border-top: var(--stroke-line) solid var(--color-line);
  }
  header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-2);
    padding: var(--space-1) var(--space-2) var(--space-1) var(--space-3);
    border-bottom: var(--stroke-line) solid var(--color-line-subtle);
  }
  h2 {
    min-width: 0;
    outline: none;
  }
  .content {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    overscroll-behavior: contain;
    padding: var(--space-3);
  }

  /* Beside the map where there is width for it. */
  @media (min-width: 700px), (orientation: landscape) {
    .atlas {
      flex-direction: row;
    }
    .panel {
      width: min(24rem, 46%);
      height: auto;
      border-top: 0;
      border-left: var(--stroke-line) solid var(--color-line);
    }
  }
  @media (min-width: 900px), (orientation: landscape) and (max-height: 500px) {
    .notes,
    .zoom {
      bottom: calc(var(--space-2) + var(--safe-bottom));
    }
    .content {
      padding-bottom: calc(var(--space-3) + var(--safe-bottom));
    }
  }
</style>
