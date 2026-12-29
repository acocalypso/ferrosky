<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* The image viewer with stretch, statistics, histogram and the image list. */
  import { onDestroy, untrack } from "svelte";
  import { api, image, unwrap, type Schemas } from "$core/api";
  import { subscribe } from "$core/events";
  import { formatBytes, formatDateTime, formatDuration, formatNumber } from "$core/format";
  import { problemText, t } from "$core/i18n.svelte";
  import { resource } from "$core/resource.svelte";
  import { route } from "$core/router.svelte";
  import { Button, Histogram, Dialog, IconButton, ImageView, Segmented, Slider, Stat, Switch, confirm, toast } from "$ui";
  import type { OverlayView } from "$ui/types";
  import {
    STRETCH,
    latest,
    mergeImages,
    previewWidth,
    pump,
    stretchQuery,
    type Stretch,
    type Summary,
  } from "./logic";
  import StarMarks from "./StarMarks.svelte";
  import { STAR_LIMIT, type Stars } from "./stars";
  import Thumb from "./Thumb.svelte";
  import TiltInspector from "./TiltInspector.svelte";

  interface Props {
    liveJobId: string | null;
    /** Why changing actions are unavailable. */
    access: string | undefined;
    colour: boolean;
  }
  let { liveJobId, access, colour }: Props = $props();

  const PAGE = 24;
  const images = resource(
    (signal) => unwrap(api.GET("/images", { params: { query: { limit: PAGE } }, signal })),
    { topics: ["image.captured", "image.saved", "image.deleted"] },
  );
  let older = $state.raw<Summary[]>([]);
  /** Cursor after the last older page; `undefined` while none was loaded. */
  let cursor = $state<string | null | undefined>(undefined);
  let removed = $state.raw(new Set<string>());
  let loadingOlder = $state(false);
  const items = $derived(mergeImages(images.data?.items ?? [], older, removed));
  const nextCursor = $derived(cursor === undefined ? images.data?.nextCursor : cursor);

  /** `null` follows the newest image. */
  let pinned = $state<string | null>(null);

  // A new capture pushes images off the first page. While someone looks back, keep them.
  let previous: readonly Summary[] = [];
  $effect(() => {
    const next = images.data?.items;
    if (!next) return;
    untrack(() => {
      if (cursor !== undefined || pinned !== null) older = mergeImages(previous, older, removed);
      previous = next;
    });
  });
  // `?image=`: opened from the course of the night. The picture may be older than the list.
  $effect(() => {
    const id = route.query.get("image");
    if (!id) return;
    untrack(() => {
      if (items.some((item) => item.id === id)) pinned = id;
      else void open(id);
    });
  });
  async function open(id: string) {
    try {
      const found = await unwrap(api.GET("/images/{id}", { params: { path: { id } } }));
      older = mergeImages([found], older, removed);
      pinned = id;
    } catch (e) {
      toast({ tone: "danger", text: problemText(e) });
    }
  }
  const unsubscribe = subscribe(["image.deleted"], (event) => {
    const { imageId } = event.data as unknown as Schemas["ImageDeletedEvent"];
    removed = new Set(removed).add(imageId);
  });
  const index = $derived(Math.max(0, items.findIndex((i) => i.id === pinned)));
  const shown = $derived(items[index]);
  const shownId = $derived(shown?.id);

  async function loadOlder() {
    if (!nextCursor) return;
    loadingOlder = true;
    try {
      const page = await unwrap(
        api.GET("/images", { params: { query: { limit: PAGE, cursor: nextCursor } } }),
      );
      older = [...older, ...page.items];
      cursor = page.nextCursor ?? null;
    } catch (e) {
      toast({ tone: "danger", text: problemText(e) });
    } finally {
      loadingOlder = false;
    }
  }

  function select(at: number) {
    const next = items[at];
    if (next) pinned = at === 0 ? null : next.id;
  }

  // Preview of the shown image.
  let stretch = $state<Stretch>({ ...STRETCH });
  const profile = resource((signal) => unwrap(api.GET("/profiles/active", { signal })), {
    topics: ["profile.activated", "settings.changed"],
  });
  /** What the daemon uses for everything the sliders have not changed. */
  const preset = $derived(
    (profile.data?.settings as { preview?: { stretch?: Partial<Stretch> } } | undefined)?.preview?.stretch,
  );
  /** Every sensor pixel, loaded once someone looks closer than the preview shows. */
  let full = $state(false);
  let magnified = false;
  let room = $state(0);
  let preview = $state.raw<Blob | null>(null);
  let previewError = $state.raw<unknown>(null);
  let loading = $state(false);
  let attempt = $state(0);
  const loader = latest<Blob>(
    (blob) => {
      preview = blob;
      previewError = null;
      loading = false;
    },
    (error) => {
      preview = null;
      previewError = error;
      loading = false;
    },
  );
  $effect(() => {
    void shownId;
    full = magnified;
  });
  const width = $derived(
    !shown || room === 0
      ? 0
      : full
        ? shown.widthPx
        : previewWidth(room, window.devicePixelRatio, shown.widthPx),
  );
  $effect(() => {
    const id = shownId;
    const query = width > 0 ? stretchQuery(width, stretch) : "";
    void attempt;
    if (!id) {
      loader.cancel();
      preview = null;
      previewError = null;
      loading = false;
      return;
    }
    if (!query) return;
    loading = true;
    loader.run((signal) => image(`/images/${id}/preview?${query}`, signal));
  });

  // Rings around the stars of the shown image.
  let marked = $state(false);
  let stars = $state.raw<Stars | null>(null);
  let starsError = $state.raw<unknown>(null);
  let starsAttempt = $state(0);
  /** Rings in the picture; more fit when it is magnified. */
  let drawn = $state(0);
  const starLoader = latest<Stars>(
    (found) => (stars = found),
    (error) => (starsError = error),
  );
  $effect(() => {
    const id = shownId;
    void starsAttempt;
    stars = null;
    starsError = null;
    if (id && marked) {
      starLoader.run((signal) =>
        unwrap(
          api.GET("/images/{id}/stars", {
            params: { path: { id }, query: { limit: STAR_LIMIT } },
            signal,
          }),
        ),
      );
    } else starLoader.cancel();
  });
  let inspecting = $state(false);

  // Live view frames.
  let live = $state.raw<Blob | null>(null);
  $effect(() => {
    const id = liveJobId;
    live = null;
    if (!id) return;
    const frames = pump<Blob>(
      (frameId, signal) => image(`/imaging/live-view/${id}?frameId=${frameId}`, signal),
      (blob) => (live = blob),
    );
    const unsubscribe = subscribe(["liveView.frame"], (event) => {
      const data = event.data as unknown as Schemas["LiveViewFrameEvent"];
      if (data.jobId === id) frames.push(data.frameId);
    });
    return () => {
      unsubscribe();
      frames.stop();
    };
  });

  // Histogram and details, only while their section is open.
  let analysis = $state(false);
  let details = $state(false);
  let histogram = $state.raw<number[]>([]);
  let file = $state.raw<Schemas["Image"]["file"]>(null);
  const histogramLoader = latest<Schemas["ImageStatisticsDto"]>(
    (stats) => (histogram = stats.histogram.counts),
    () => (histogram = []),
  );
  const fileLoader = latest<Schemas["Image"]>(
    (detail) => (file = detail.file),
    () => (file = null),
  );
  $effect(() => {
    const id = shownId;
    histogram = [];
    if (id && analysis) {
      histogramLoader.run((signal) =>
        unwrap(api.GET("/images/{id}/stats", { params: { path: { id }, query: { bins: 256 } }, signal })),
      );
    } else histogramLoader.cancel();
  });
  $effect(() => {
    const id = shownId;
    void shown?.saved;
    file = null;
    if (id && details) {
      fileLoader.run((signal) =>
        unwrap(api.GET("/images/{id}", { params: { path: { id } }, signal })),
      );
    } else fileLoader.cancel();
  });

  onDestroy(() => {
    unsubscribe();
    loader.cancel();
    starLoader.cancel();
    histogramLoader.cancel();
    fileLoader.cancel();
  });

  const name = (item: Summary) =>
    item.targetName || item.fileName?.split(/[\\/]/).pop() || t(`capture.type.${item.type}`);

  let downloading = $state(false);
  async function download(item: Summary) {
    downloading = true;
    try {
      const blob = await image(`/images/${item.id}/file`);
      const url = URL.createObjectURL(blob);
      const link = document.createElement("a");
      link.href = url;
      link.download =
        item.fileName?.split(/[\\/]/).pop() ??
        `${item.id}.${blob.type.includes("tif") ? "tiff" : "fits"}`;
      link.click();
      setTimeout(() => URL.revokeObjectURL(url), 60_000);
    } catch (e) {
      toast({ tone: "danger", text: problemText(e) });
    } finally {
      downloading = false;
    }
  }

  let deleting = $state(false);
  async function remove(item: Summary) {
    const yes = await confirm({
      title: t("capture.delete.title"),
      message: t(item.saved ? "capture.delete.saved" : "capture.delete.memory", { name: name(item) }),
      confirmLabel: t("capture.delete"),
      cancelLabel: t("capture.cancel"),
      closeLabel: t("capture.close"),
      danger: true,
    });
    if (!yes) return;
    deleting = true;
    try {
      await unwrap(
        api.DELETE("/images/{id}", {
          params: { path: { id: item.id }, query: { deleteFile: true } },
        }),
      );
      removed = new Set(removed).add(item.id);
      pinned = null;
    } catch (e) {
      toast({ tone: "danger", text: problemText(e) });
    } finally {
      deleting = false;
    }
  }

  const stats = $derived(shown?.stats);
</script>

{#snippet bar()}
  <div class="bar">
    <Segmented
      hideLabel
      label={t("capture.stretch")}
      bind:value={() => String(stretch.mode), (v) => (stretch = { ...stretch, mode: v === "none" ? "none" : "auto" })}
      options={[
        { value: "auto", label: t("capture.stretch.auto") },
        { value: "none", label: t("capture.stretch.none") },
      ]}
    />
    <Button icon="settings" aria-expanded={analysis} aria-controls="stretch-panel" onclick={() => (analysis = !analysis)}>
      {t("capture.stretch.adjust")}
    </Button>
  </div>
{/snippet}

{#snippet overlay(view: OverlayView)}
  {#if stars && shown}<StarMarks {stars} {view} bind:drawn rotated={shown.viewRotated === true} />{/if}
{/snippet}

<div class="stage">
<div class="viewer" bind:clientWidth={room}>
  <ImageView
    {...liveJobId || !shown ? {} : { bar, overlay, fullWidth: shown.widthPx }}
    onmagnify={(next) => {
      magnified = next;
      if (next) full = true;
    }}
    label={liveJobId ? t("capture.live") : t("capture.image")}
    source={liveJobId ? live : preview}
    rotated={!liveJobId && shown?.viewRotated === true}
    labels={{
      zoomIn: t("capture.zoomIn"),
      zoomOut: t("capture.zoomOut"),
      fit: t("capture.fit"),
      actualSize: "1:1",
    }}
    emptyText={liveJobId
      ? t("capture.live.waiting")
      : previewError
        ? problemText(previewError)
        : loading || (images.loading && !images.data)
          ? t("capture.loading")
          : t("capture.noImage")}
    errorText={t("capture.badImage")}
  />
</div>
{#if analysis && shown && !liveJobId}
  <section id="stretch-panel" class="panel" aria-label={t("capture.stretch.title")}>
    <div class="panel-head">
      <h2>{t("capture.stretch.title")}</h2>
      <IconButton icon="close" variant="ghost" label={t("capture.close")} onclick={() => (analysis = false)} />
    </div>
    <Histogram summary={t("capture.histogram")} bins={histogram} height={80} emptyText={t("capture.histogram.none")} />
    {#if stretch.mode === "auto"}
      <Slider
        label={t("capture.stretch.median")}
        min={0.05}
        max={0.5}
        step={0.01}
        value={stretch.targetMedian ?? preset?.targetMedian ?? 0.2}
        format={(v) => formatNumber(v, 2)}
        onchange={(v) => (stretch = { ...stretch, targetMedian: v })}
      />
      <Slider
        label={t("capture.stretch.shadows")}
        min={-5}
        max={0}
        step={0.1}
        value={stretch.shadowClipMad ?? preset?.shadowClipMad ?? -2.8}
        format={(v) => formatNumber(v, 1)}
        onchange={(v) => (stretch = { ...stretch, shadowClipMad: v })}
      />
      {#if colour}
        <Switch label={t("capture.stretch.linked")} bind:checked={() => stretch.linked ?? preset?.linked ?? false, (v) => (stretch = { ...stretch, linked: v })} />
      {/if}
      <Button variant="ghost" onclick={() => (stretch = { ...STRETCH })}>{t("capture.stretch.reset")}</Button>
    {:else}
      <p>{t("capture.stretch.linearHint")}</p>
    {/if}
  </section>
{/if}
</div>

{#if shown && !liveJobId}
  <div class="judge">
    <Button aria-pressed={marked} onclick={() => (marked = !marked)}>{t("capture.marks")}</Button>
    <Button onclick={() => (inspecting = true)}>{t("capture.tilt")}</Button>
    {#if marked}
      <p role="status">
        {#if starsError}
          {t("capture.marks.failed")} {problemText(starsError)}
          <Button onclick={() => (starsAttempt += 1)}>{t("capture.retry")}</Button>
        {:else if !stars}{t("capture.marks.searching")}
        {:else if stars.starCount > drawn}
          {t("capture.marks.some", { count: formatNumber(stars.starCount), drawn: formatNumber(drawn) })}
        {:else}{t("capture.stat.stars")}: {formatNumber(stars.starCount)}{/if}
      </p>
    {/if}
  </div>
{/if}

{#if shown}
  <Dialog bind:open={inspecting} size="large" title={t("capture.tilt")} closeLabel={t("capture.close")}>
    <TiltInspector {shown} />
  </Dialog>
{/if}

{#if liveJobId || shown}
<div class="nav">
  {#if liveJobId}
    <p role="status">{t("capture.live.running")}</p>
  {:else if shown}
    <IconButton icon="chevron-left" label={t("capture.older")} disabled={index >= items.length - 1} onclick={() => select(index + 1)} />
    <p class="caption" data-testid="caption" data-image={shown.id}>
      <span>{name(shown)}</span>
      <span class="tabular">
        {formatDuration(shown.exposureS)}{shown.filter ? `, ${shown.filter}` : ""}, {formatDateTime(shown.capturedAt)}
      </span>
      {#if loading}<span role="status">{t("capture.loading")}</span>{/if}
    </p>
    <IconButton icon="chevron-right" label={t("capture.newer")} disabled={index === 0} onclick={() => select(index - 1)} />
    {#if pinned}<Button variant="ghost" onclick={() => (pinned = null)}>{t("capture.latest")}</Button>{/if}
    {#if previewError}<Button onclick={() => (attempt += 1)}>{t("capture.retry")}</Button>{/if}
  {/if}
</div>
{/if}

{#if images.error}
  <p class="problem" role="alert">
    {t("capture.listFailed")} {problemText(images.error)}
    <Button onclick={() => void images.reload()}>{t("capture.retry")}</Button>
  </p>
{/if}

{#if items.length > 0}
  <ul class="strip" aria-label={t("capture.images")}>
    {#each items as item, at (item.id)}
      <li>
        <Thumb
          id={item.id}
          label={t("capture.thumbnail", { name: name(item), time: formatDateTime(item.capturedAt) })}
          current={at === index}
          rotated={item.viewRotated === true}
          onselect={() => select(at)}
        />
      </li>
    {/each}
    {#if nextCursor}
      <li class="more">
        <Button busy={loadingOlder} onclick={() => void loadOlder()}>{t("capture.loadOlder")}</Button>
      </li>
    {/if}
  </ul>
{/if}

{#if shown && !liveJobId}
  <div class="stats">
    <Stat label={t("capture.stat.hfr")} value={shown.hfrPx == null ? null : formatNumber(shown.hfrPx, 2)} unit="px" />
    <Stat label={t("capture.stat.stars")} value={shown.starCount == null ? null : formatNumber(shown.starCount)} />
    <Stat label={t("capture.stat.median")} value={stats ? formatNumber(stats.median, 0) : null} />
    <Stat label={t("capture.stat.mean")} value={stats ? formatNumber(stats.mean, 0) : null} />
    <Stat label={t("capture.stat.stdev")} value={stats ? formatNumber(stats.stdev, 1) : null} />
  </div>
{/if}

{#if shown}
  <details ontoggle={(e) => (details = e.currentTarget.open)}>
    <summary>{t("capture.details")}</summary>
    <div class="fields">
      <dl class="facts">
        <dt>{t("capture.frameType")}</dt>
        <dd>{t(`capture.type.${shown.type}`)}</dd>
        <dt>{t("capture.size")}</dt>
        <dd>{shown.widthPx}×{shown.heightPx}, {t("capture.binning")} {shown.binning}×{shown.binning}</dd>
        <dt>{t("capture.gain")} / {t("capture.offset")}</dt>
        <dd>{formatNumber(shown.gain)} / {formatNumber(shown.offset)}</dd>
        <dt>{t("capture.temperature")}</dt>
        <dd>{formatNumber(shown.sensorTemperatureC, 1)} °C</dd>
        <dt>{t("capture.stat.range")}</dt>
        <dd>{formatNumber(stats?.min, 0)} / {formatNumber(stats?.max, 0)}</dd>
        <dt>{t("capture.stat.mad")}</dt>
        <dd>{formatNumber(stats?.mad, 1)}</dd>
        <dt>FWHM / {t("capture.stat.eccentricity")}</dt>
        <dd>{formatNumber(shown.fwhmPx, 2)}{shown.fwhmPx == null ? "" : " px"} / {formatNumber(shown.eccentricity, 2)}</dd>
        <dt>{t("capture.file")}</dt>
        <dd>
          {#if shown.saved}{file?.path ?? shown.fileName ?? ""}{file ? ` (${formatBytes(file.sizeBytes)})` : ""}
          {:else}{t("capture.inMemory")}{/if}
        </dd>
      </dl>
      <div class="actions">
        <Button busy={downloading} onclick={() => void download(shown)}>{t("capture.download")}</Button>
        <Button variant="danger" busy={deleting} disabledReason={access} onclick={() => void remove(shown)}>
          {t("capture.delete")}
        </Button>
      </div>
    </div>
  </details>
{/if}

<style>
  /* The image fills the space: tall on a desk, about half a phone screen. */
  .viewer {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    /* Grows when the buttons below the image need two rows. */
    min-height: clamp(16rem, 50dvh, 28rem);
    min-width: 0;
  }

  .stage {
    position: relative;
    min-width: 0;
  }

  .bar {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-inline);
  }

  .panel {
    display: flex;
    flex-direction: column;
    gap: var(--space-2);
    margin-top: var(--space-2);
    padding: var(--space-2) var(--space-3) var(--space-3);
    background: var(--color-surface);
    border: var(--stroke-line) solid var(--color-line);
    border-radius: var(--radius-card);
  }

  .panel-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-2);
  }

  .panel h2 {
    font-size: var(--text-section);
  }

  .judge {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-inline);
    margin-top: var(--space-2);
    font-size: var(--text-caption);
  }

  .nav {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-2);
    min-height: var(--hit-min);
  }

  .caption {
    display: flex;
    flex: 1;
    flex-direction: column;
    min-width: 0;
    overflow-wrap: anywhere;
    font-size: var(--text-caption);
  }

  .strip {
    display: flex;
    gap: var(--space-2);
    overflow-x: auto;
    padding: var(--space-1);
    list-style: none;
  }

  .strip li {
    flex: none;
  }

  .more {
    align-self: center;
  }

  .stats {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(6.5rem, 1fr));
    gap: var(--space-2);
  }

  .fields {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
    min-width: 0;
    padding-block: var(--space-2);
  }

  .facts {
    display: grid;
    grid-template-columns: minmax(0, max-content) minmax(0, 1fr);
    gap: var(--space-1) var(--space-3);
  }

  dt {
    color: var(--color-ink-muted);
  }

  dd {
    overflow-wrap: anywhere;
  }

  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-3);
  }

  .problem {
    color: var(--color-danger);
  }

  @media (min-width: 40rem) and (orientation: landscape) {
    .viewer {
      min-height: max(17rem, calc(100dvh - 21rem));
    }
  }

  /* Over the image where there is room, so the effect stays in view. */
  @media (min-width: 60rem) and (min-height: 40rem) {
    .panel {
      position: absolute;
      top: var(--space-2);
      right: var(--space-2);
      width: 19rem;
      margin: 0;
      box-shadow: var(--shadow-overlay);
    }
  }
</style>
