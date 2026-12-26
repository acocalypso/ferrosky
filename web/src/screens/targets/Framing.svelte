<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* The camera's field on a survey image that the daemon delivers. */
  import { untrack } from "svelte";
  import { ApiProblem, api, image, unwrap, type Schemas } from "$core/api";
  import { loadSetting, storeSetting } from "$core/daemon";
  import { formatNumber } from "$core/format";
  import { problemText, t } from "$core/i18n.svelte";
  import { resource } from "$core/resource.svelte";
  import { Button, ImageView, NumberInput, ProgressBar, Select } from "$ui";
  import FromFile from "./FromFile.svelte";
  import { orderFor, sampling, scaleOf, tilePath, type Cutout } from "./hips";
  import { fieldDiffers } from "./logic";

  interface Props {
    raDeg: number;
    decDeg: number;
    /** The picture this framing was taken from. */
    picture: Schemas["FileFraming"] | null;
    /** Why no picture can be taken over now. */
    disabledReason: string | undefined;
    rotation: number | null;
  }
  let { raDeg, decDeg, picture, disabledReason, rotation = $bindable() }: Props = $props();

  type Source = Schemas["SurveySource"];
  interface View {
    canvas: HTMLCanvasElement;
    cutout: Cutout;
    /** `null` without camera or focal length; then only the field of the picture is known. */
    field: Schemas["Field"] | null;
    source: Source;
    /** The chosen survey that did not answer, so the default is shown. */
    instead: Source | null;
    missing: number;
    /** The survey has no picture of this place. */
    blank: boolean;
  }
  const CHOICE = "ferrosky.survey";
  const sources = resource((signal) => unwrap(api.GET("/surveys/sources", { signal })));
  let choice = $state(loadSetting(CHOICE) ?? "");
  // A survey that this daemon does not offer falls back to the default.
  const source = $derived(sources.data?.find((s) => s.id === choice) ?? sources.data?.[0]);

  let view = $state.raw<View | null>(null);
  let progress = $state<number | null>(null);
  let busy = $state(false);
  let failure = $state("");
  let fieldFailure = $state("");
  let controller: AbortController | null = null;

  /** The cut-out from one survey, or `null` when it was aborted. Throws when no tile came. */
  async function draw(source: Source, cutout: Cutout, signal: AbortSignal) {
    const size = source.tileWidth;
    const order = orderFor(cutout, size, source.maxOrder);
    const plan = sampling(cutout, order, size);
    // Not `OffscreenCanvas`: Safari has it only since 16.4.
    const surface = document.createElement("canvas");
    surface.width = surface.height = size;
    const scratch = surface.getContext("2d", { willReadFrequently: true });
    const tiles: (Uint8ClampedArray | null)[] = [];
    let missing = 0;
    let empty = 0;
    let first: unknown;
    for (const [i, index] of plan.tiles.entries()) {
      progress = i / plan.tiles.length;
      try {
        const bitmap = await createImageBitmap(await image(tilePath(source.id, order, index), signal));
        scratch?.clearRect(0, 0, size, size);
        scratch?.drawImage(bitmap, 0, 0, size, size);
        bitmap.close();
        tiles.push(scratch?.getImageData(0, 0, size, size).data ?? null);
      } catch (error) {
        if (signal.aborted) return null;
        tiles.push(null);
        if (error instanceof ApiProblem && error.reason === "survey-empty") {
          empty++;
          continue;
        }
        first ??= error;
        missing++;
        // A dead server would keep the user waiting for every tile.
        if (missing >= 3 && missing === tiles.length) throw first;
      }
    }
    if (missing > 0 && missing + empty === plan.tiles.length) throw first;
    const canvas = document.createElement("canvas");
    canvas.width = cutout.width;
    canvas.height = cutout.height;
    const context = canvas.getContext("2d");
    if (!context) return null;
    const pixels = context.createImageData(cutout.width, cutout.height);
    for (let at = 0; at < plan.tile.length; at++) {
      const data = tiles[plan.tile[at] as number];
      const from = (plan.offset[at] as number) * 4;
      pixels.data[at * 4] = data?.[from] ?? 0;
      pixels.data[at * 4 + 1] = data?.[from + 1] ?? 0;
      pixels.data[at * 4 + 2] = data?.[from + 2] ?? 0;
      pixels.data[at * 4 + 3] = 255;
    }
    context.putImageData(pixels, 0, 0);
    return { canvas, missing, blank: empty === plan.tiles.length };
  }

  async function load() {
    controller?.abort();
    const mine = (controller = new AbortController());
    const signal = mine.signal;
    busy = true;
    failure = "";
    fieldFailure = "";
    progress = null;
    try {
      if (!sources.data) await sources.reload();
      const wanted = source;
      const standard = sources.data?.[0];
      if (!wanted || !standard) throw sources.error ?? new Error(t("targets.framing.noSurvey"));
      let field: Schemas["Field"] | null = null;
      try {
        field = await unwrap(api.POST("/framing/fov", { body: {}, signal }));
      } catch (error) {
        if (signal.aborted) return;
        // The field of the picture is enough to show where it points.
        if (!picture) throw error;
        fieldFailure = problemText(error);
      }
      const across = Math.max(field?.diagonalDeg ?? 0, picture ? Math.hypot(picture.widthDeg, picture.heightDeg) : 0);
      const cutout: Cutout = { width: 640, height: 480, fovDeg: Math.min(20, Math.max(0.2, across * 1.6)), raDeg, decDeg };
      let shown = wanted;
      let result;
      try {
        result = await draw(wanted, cutout, signal);
      } catch (error) {
        if (wanted.id === standard.id) throw error;
        shown = standard;
        result = await draw(standard, cutout, signal);
      }
      if (result && !signal.aborted) {
        view = { ...result, cutout, field, source: shown, instead: shown === wanted ? null : wanted };
      }
    } catch (error) {
      if (!signal.aborted) failure = problemText(error);
    } finally {
      if (mine === controller) busy = false;
    }
  }

  // Another target or picture: drop the old view. A picture shows its framing without a click.
  $effect(() => {
    void [raDeg, decDeg];
    const taken = picture !== null;
    untrack(() => {
      view = null;
      failure = "";
      fieldFailure = "";
      busy = false;
      if (taken) void load();
    });
    return () => controller?.abort();
  });

  const box = (view: View, field: { widthDeg: number; heightDeg: number }) => {
    const size = (deg: number) => 2 * Math.tan((deg * Math.PI) / 360) * scaleOf(view.cutout);
    return { width: size(field.widthDeg), height: size(field.heightDeg) };
  };
  const frame = $derived(view?.field ? box(view, view.field) : null);
  /** The field of the picture, when it is another one than the camera's. */
  const old = $derived(view && picture && (!view.field || fieldDiffers(picture, view.field)) ? box(view, picture) : null);
  const deg = (value: number) => formatNumber(value, 2);
</script>

{#snippet surveys()}
  {#if sources.data && sources.data.length > 1 && source}
    <Select
      label={t("targets.survey")}
      help={t("targets.survey.help")}
      placeholder={source.name}
      closeLabel={t("targets.close")}
      emptyText={t("targets.framing.noSurvey")}
      options={sources.data.map((s) => ({ value: s.id, label: s.name }))}
      bind:value={() => source.id, (id) => (choice = id)}
      onchange={(id) => {
        storeSetting(CHOICE, id);
        if (view) void load();
      }}
    />
  {/if}
{/snippet}

<div class="framing">
  {#if view}
    {#if view.field}
      <p>{t("targets.framing.field", { width: deg(view.field.widthDeg), height: deg(view.field.heightDeg), focal: formatNumber(view.field.train.focalMm, 0) })}</p>
    {/if}
    {#if picture}
      <p role="status">
        {t(picture.solver ? "targets.file.solved" : "targets.file.read")}
        {#if old && view.field}
          {t("targets.file.differs", { width: deg(picture.widthDeg), height: deg(picture.heightDeg), ownWidth: deg(view.field.widthDeg), ownHeight: deg(view.field.heightDeg) })}
        {:else if old}
          {t("targets.file.field", { width: deg(picture.widthDeg), height: deg(picture.heightDeg) })}
        {/if}
      </p>
    {/if}
    {#if fieldFailure}<p role="alert">{fieldFailure}</p>{/if}
    <NumberInput label={t("targets.framing.rotation")} bind:value={rotation} unit="°" min={0} max={360} invalidText={t("targets.invalidNumber")} />
    {@render surveys()}
    {#if busy}<ProgressBar label={t("targets.framing.loading")} value={progress} />{/if}
    {#if view.instead}
      <p role="status">{t("targets.survey.down", { survey: view.instead.name, shown: view.source.name })}</p>
      <Button {busy} onclick={() => void load()}>{t("targets.retry")}</Button>
    {/if}
    {#if view.blank}<p role="status">{t("targets.survey.empty", { survey: view.source.name })}</p>{/if}
    <div class="viewer">
      <ImageView
        label={t("targets.framing.label")}
        source={view.canvas}
        labels={{ zoomIn: t("targets.zoomIn"), zoomOut: t("targets.zoomOut"), fit: t("targets.zoomFit"), actualSize: "1:1" }}
        emptyText={t("targets.loading")}
        errorText={t("targets.framing.failed")}
      >
        {#snippet overlay({ scale, width, height })}
          <svg {width} {height} aria-hidden="true">
            {#if old && picture}
              <rect
                class="old"
                x={(width - old.width) / 2}
                y={(height - old.height) / 2}
                width={old.width}
                height={old.height}
                transform="rotate({-picture.positionAngleDeg} {width / 2} {height / 2})"
                fill="none"
                stroke="currentColor"
                stroke-width={1 / scale}
              />
            {/if}
            {#if frame}
              <rect
                class="camera"
                x={(width - frame.width) / 2}
                y={(height - frame.height) / 2}
                width={frame.width}
                height={frame.height}
                transform="rotate({-(rotation ?? 0)} {width / 2} {height / 2})"
                fill="none"
                stroke="currentColor"
                stroke-width={2 / scale}
              />
              <!-- The camera's top edge. -->
              <line
                x1={width / 2}
                x2={width / 2}
                y1={(height - frame.height) / 2}
                y2={(height - frame.height) / 2 - 12 / scale}
                transform="rotate({-(rotation ?? 0)} {width / 2} {height / 2})"
                stroke="currentColor"
                stroke-width={2 / scale}
              />
            {/if}
          </svg>
        {/snippet}
      </ImageView>
    </div>
    <p class="note">
      {t("targets.framing.orientation")}
      {view.source.name}: {view.source.attribution}.
      {#if view.source.licenseUrl}<a href={view.source.licenseUrl} target="_blank" rel="noopener noreferrer">{view.source.license}</a>{/if}
    </p>
    {#if view.missing > 0}<p role="status">{t("targets.framing.missing", { count: view.missing })}</p>{/if}
  {:else}
    {@render surveys()}
    {#if busy}<ProgressBar label={t("targets.framing.loading")} value={progress} />{/if}
    <Button icon="image" {busy} onclick={() => void load()}>{t("targets.framing.show")}</Button>
  {/if}
  {#if failure}<p role="alert">{failure}</p>{/if}
  <h4>{t("targets.file")}</h4>
  <FromFile {disabledReason} />
</div>

<style>
  .framing {
    display: flex;
    flex-direction: column;
    gap: var(--space-2);
    min-width: 0;
  }
  .viewer {
    height: min(26rem, 80dvh);
  }
  .note {
    font-size: var(--text-caption);
    color: var(--color-ink-muted);
  }
  h4 {
    margin: var(--space-2) 0 0;
  }
  p {
    overflow-wrap: anywhere;
  }
</style>
