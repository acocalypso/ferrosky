<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* The camera's field on the map: where, how it is turned, how many panels, and what then. */
  import { api, unwrap } from "$core/api";
  import { formatDec, formatNumber, formatRa } from "$core/format";
  import { problemText, t } from "$core/i18n.svelte";
  import { Button, IconButton, NumberInput, Segmented, Slider, Switch, TextInput, confirm, toast } from "$ui";
  import { saveTarget } from "../targets/actions";
  import type { HorizonPoint } from "../targets/logic";
  import type { mountReadiness } from "../targets/readiness.svelte";
  import SequenceUse from "../targets/SequenceUse.svelte";
  import type { Frame } from "./frame.svelte";
  import Move from "./Move.svelte";
  import type { AtlasSettings } from "./settings.svelte";
  import type { Sky } from "./sky.svelte";

  interface Props {
    sky: Sky;
    frame: Frame;
    settings: AtlasSettings;
    ready: ReturnType<typeof mountReadiness>;
    horizon: readonly HorizonPoint[];
    inCatalogue: (id: string) => boolean;
  }
  let { sky, frame, settings, ready, horizon, inCatalogue }: Props = $props();

  const deg = (value: number) => formatNumber(value, 2);
  const angle = (value: number) => Math.round((((value % 360) + 360) % 360) * 10) / 10;
  const write = $derived(ready.writeReason ? { disabledReason: ready.writeReason } : {});

  /** The angle of the newest solved picture. */
  let solved = $state<number | null>(null);
  $effect(() => {
    const controller = new AbortController();
    unwrap(api.GET("/jobs", { params: { query: { state: "succeeded" } }, signal: controller.signal })).then(
      ({ items }) => {
        const angles = items
          .filter((job) => /^(platesolve\.|observatory\.(center|solve))/.test(job.kind))
          .sort((a, b) => Date.parse(b.finishedAt ?? b.createdAt) - Date.parse(a.finishedAt ?? a.createdAt))
          .map((job) => (job.result as { positionAngleDeg?: unknown } | null)?.positionAngleDeg);
        const found = angles.find((value) => typeof value === "number" && Number.isFinite(value));
        solved = typeof found === "number" ? angle(found) : null;
      },
      () => {}, // Then there is no angle to offer.
    );
    return () => controller.abort();
  });

  let busy = $state(false);
  let mosaicError = $state("");

  async function save() {
    const center = frame.center;
    if (!center) return;
    busy = true;
    mosaicError = "";
    try {
      const field = frame.camera ?? frame.second;
      if (frame.isMosaic && field) {
        const added = await unwrap(
          api.POST("/framing/mosaic/targets", {
            body: { name: frame.name.slice(0, 80), ...center, rotationDeg: settings.rotation, ...frame.mosaic, train: field.train },
          }),
        );
        toast({ tone: "success", text: t("atlas.mosaic.saved", { count: added.panels.length }) });
      } else {
        const id = frame.onObject ? sky.selected?.id : undefined;
        await saveTarget({ name: frame.name, ...center, rotationDeg: settings.rotation, catalogId: id && inCatalogue(id) ? id : undefined });
      }
    } catch (error) {
      mosaicError = problemText(error);
    } finally {
      busy = false;
    }
  }

  async function writeBack() {
    busy = true;
    try {
      const outcome = await frame.writeBack();
      frame.apply();
      toast({ tone: outcome === "saved" ? "success" : "danger", text: t(`atlas.sequence.${outcome}`) });
    } catch (error) {
      toast({ tone: "danger", text: problemText(error) });
    } finally {
      busy = false;
    }
  }
  async function leave() {
    const changed =
      frame.center?.raDeg !== frame.editing?.original?.raDeg ||
      frame.center?.decDeg !== frame.editing?.original?.decDeg ||
      settings.rotation !== frame.editing?.originalRotation;
    if (
      changed &&
      !(await confirm({
        title: t("atlas.sequence.leaveQuestion"),
        message: t("atlas.sequence.leaveDetail"),
        confirmLabel: t("atlas.sequence.leave"),
        cancelLabel: t("targets.cancel"),
        closeLabel: t("targets.close"),
      }))
    )
      return;
    frame.stopEditing();
  }
</script>

{#snippet moving()}
  <div class="pad" role="group" aria-label={t("atlas.move")}>
    <span class="up"><IconButton icon="chevron-up" label={t("atlas.move.up")} onclick={() => frame.nudge(0, 1)} /></span>
    <span class="left"><IconButton icon="chevron-left" label={t("atlas.move.left")} onclick={() => frame.nudge(-1, 0)} /></span>
    <span class="mid"><IconButton icon="target" label={t("atlas.move.origin")} disabled={!frame.origin} onclick={() => frame.toOrigin()} /></span>
    <span class="right"><IconButton icon="chevron-right" label={t("atlas.move.right")} onclick={() => frame.nudge(1, 0)} /></span>
    <span class="down"><IconButton icon="chevron-down" label={t("atlas.move.down")} onclick={() => frame.nudge(0, -1)} /></span>
  </div>
  <Segmented
    label={t("atlas.move.step")}
    options={[{ value: "fine", label: t("atlas.move.fine") }, { value: "coarse", label: t("atlas.move.coarse") }]}
    value={settings.coarse ? "coarse" : "fine"}
    onchange={(value) => (settings.coarse = value === "coarse")}
  />
  <p class="note">{t("atlas.move.hold")}</p>
{/snippet}

<div class="frame" data-testid="atlas-frame">
  {#if frame.editing}
    <h3>{t("atlas.sequence.editing", { name: frame.editing.name })}</h3>
  {:else}
    <Segmented
      label={t("atlas.source")}
      options={[{ value: "object", label: t("atlas.source.object"), disabled: !sky.selected }, { value: "view", label: t("atlas.source.view") }]}
      value={frame.source}
      onchange={(value) => frame.setSource(value as "object" | "view")}
    />
  {/if}

  {#if frame.center}
    <p class="place">
      {formatRa(frame.center.raDeg)}, {formatDec(frame.center.decDeg)}
      {#if frame.offsetArcmin > 0.05}<br />{t("atlas.offset", { minutes: formatNumber(frame.offsetArcmin, 1) })}{/if}
    </p>
  {/if}
  {#if frame.camera}
    <p>{t("targets.framing.field", { width: deg(frame.camera.widthDeg), height: deg(frame.camera.heightDeg), focal: formatNumber(frame.camera.train.focalMm, 0) })}</p>
  {:else}
    <p>{t("atlas.noCamera")}</p>
  {/if}

  {#if frame.editing}
    {@render moving()}
  {:else if frame.moving}
    {@render moving()}
    <div class="actions">
      <Button variant="primary" icon="check" onclick={() => frame.apply()}>{t("atlas.move.apply")}</Button>
      <Button onclick={() => frame.restore()}>{t("atlas.move.restore")}</Button>
    </div>
  {:else}
    <div class="actions">
      <Button icon="frame" onclick={() => frame.startMoving()}>{t("atlas.move.start")}</Button>
      <Button icon="fit" onclick={() => frame.fit()}>{t("atlas.fit")}</Button>
    </div>
  {/if}

  <Slider label={t("targets.framing.rotation")} min={0} max={359} step={1} unit="°" value={Math.round(settings.rotation) % 360} format={() => formatNumber(settings.rotation, 1)} oninput={(value) => (settings.rotation = value)} />
  <NumberInput label={t("atlas.rotation.exact")} value={settings.rotation} unit="°" min={0} max={360} invalidText={t("targets.invalidNumber")} onchange={(value) => (settings.rotation = angle(value ?? 0))} />
  <div class="actions">
    <Button disabled={settings.rotation === 0} onclick={() => (settings.rotation = 0)}>{t("atlas.rotation.reset")}</Button>
    {#if solved !== null}
      <Button icon="rotator" onclick={() => (settings.rotation = solved ?? 0)}>{t("atlas.rotation.solved", { angle: formatNumber(solved, 1) })}</Button>
    {/if}
  </div>

  {#if frame.editing}
    <div class="actions">
      <Button variant="primary" icon="check" {busy} {...write} onclick={() => void writeBack()}>{t("atlas.sequence.apply")}</Button>
      <Button onclick={() => frame.revert()}>{t("atlas.move.restore")}</Button>
      <Button icon="fit" onclick={() => frame.fit()}>{t("atlas.fit")}</Button>
      <Button onclick={() => void leave()}>{t("atlas.sequence.leave")}</Button>
    </div>
  {:else}
    <TextInput label={t("atlas.name")} placeholder={frame.name} bind:value={() => frame.typedName, (value) => (frame.typedName = value)} maxlength={80} />
    {#if frame.center}<Move {sky} {ready} {horizon} goal={{ ...frame.center, name: frame.name }} />{/if}
    <div class="actions">
      <Button icon="plus" {busy} {...write} onclick={() => void save()}>{t(frame.isMosaic ? "atlas.mosaic.save" : "atlas.keep")}</Button>
      {#if frame.center}<SequenceUse name={frame.name} raDeg={frame.center.raDeg} decDeg={frame.center.decDeg} disabledReason={ready.writeReason} />{/if}
    </div>
    {#if mosaicError}<p role="alert">{mosaicError}</p>{/if}
  {/if}

  <Switch label={t("atlas.showField")} bind:checked={settings.showField} />
  {#if !frame.editing}
    <details open={frame.isMosaic}>
      <summary>{t("atlas.mosaic")}</summary>
      {#if frame.field}
        <div class="fields">
          <NumberInput label={t("atlas.mosaic.columns")} value={settings.columns} min={1} max={16} decimals={0} invalidText={t("targets.invalidNumber")} onchange={(value) => (settings.columns = Math.round(value ?? 1))} />
          <NumberInput label={t("atlas.mosaic.rows")} value={settings.rows} min={1} max={16} decimals={0} invalidText={t("targets.invalidNumber")} onchange={(value) => (settings.rows = Math.round(value ?? 1))} />
          <NumberInput label={t("atlas.mosaic.overlap")} value={settings.overlapPercent} unit="%" min={0} max={90} decimals={0} invalidText={t("targets.invalidNumber")} onchange={(value) => (settings.overlapPercent = Math.round(value ?? 0))} />
        </div>
      {:else}
        <p>{t("atlas.noCamera")}</p>
      {/if}
    </details>
  {/if}
  <details open={settings.showSecond}>
    <summary>{t("atlas.second")}</summary>
    <div class="fields">
      <Switch label={t("atlas.second.show")} help={t("atlas.second.help")} bind:checked={settings.showSecond} />
      {#if settings.showSecond}
        <NumberInput label={t("atlas.second.width")} value={settings.second.widthPx} unit="px" min={1} max={100000} decimals={0} invalidText={t("targets.invalidNumber")} onchange={(value) => value && (settings.second.widthPx = Math.round(value))} />
        <NumberInput label={t("atlas.second.height")} value={settings.second.heightPx} unit="px" min={1} max={100000} decimals={0} invalidText={t("targets.invalidNumber")} onchange={(value) => value && (settings.second.heightPx = Math.round(value))} />
        <NumberInput label={t("atlas.second.pixel")} value={settings.second.pixelUm} unit="µm" min={0.1} max={100} invalidText={t("targets.invalidNumber")} onchange={(value) => value && (settings.second.pixelUm = value)} />
        <NumberInput label={t("atlas.second.focal")} value={settings.second.focalMm} unit="mm" min={1} max={100000} invalidText={t("targets.invalidNumber")} onchange={(value) => value && (settings.second.focalMm = value)} />
        {#if frame.second}<p>{t("targets.framing.field", { width: deg(frame.second.widthDeg), height: deg(frame.second.heightDeg), focal: formatNumber(frame.second.train.focalMm, 0) })}</p>{/if}
      {/if}
    </div>
  </details>
</div>

<style>
  .frame,
  .fields {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
    min-width: 0;
  }
  .place {
    font-variant-numeric: tabular-nums;
    font-weight: var(--weight-strong);
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-2);
  }
  .actions > :global(.fs-btn) {
    flex: 1 1 8rem;
  }
  .pad {
    display: grid;
    grid-template: ". up ." "left mid right" ". down ." / var(--hit-min) var(--hit-min) var(--hit-min);
    justify-content: center;
    gap: var(--space-1);
  }
  .up {
    grid-area: up;
  }
  .left {
    grid-area: left;
  }
  .mid {
    grid-area: mid;
  }
  .right {
    grid-area: right;
  }
  .down {
    grid-area: down;
  }
  .note {
    font-size: var(--text-caption);
  }
</style>
