<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* One target: whether it is up, move there, the night's altitude, framing and saving. */
  import { untrack } from "svelte";
  import { api, unwrap, type Schemas } from "$core/api";
  import { formatDec, formatNumber, formatRa } from "$core/format";
  import { locale, problemText, t } from "$core/i18n.svelte";
  import type { Job } from "$core/jobs.svelte";
  import { loadSetting, storeSetting } from "$core/daemon";
  import { navigate } from "$core/router.svelte";
  import { Badge, Button, Card, NumberInput, Select, Skeleton, Stat, Switch, confirm, toast } from "$ui";
  import AltitudeChart from "./AltitudeChart.svelte";
  import Framing from "./Framing.svelte";
  import {
    bestTime,
    clock,
    levelAt,
    slewRefusal,
    visibility,
    type Night,
    type Sample,
    type SlewState,
  } from "./logic";
  import { cameraAngle, taken } from "./taken.svelte";
  import { motion } from "./motion.svelte";
  import type { Target } from "./target";

  interface Props {
    target: Target;
    night: Night | undefined;
    zone: string | null;
    now: number;
    /** Everything but the altitude that decides whether the mount may move. */
    mount: Omit<SlewState, "level">;
    centerReason: string | undefined;
    writeReason: string | undefined;
  }
  let { target, night, zone, now, mount, centerReason, writeReason }: Props = $props();

  let forecast = $state.raw<{ key: string; live: Schemas["CatalogVisibility"]; night: Schemas["CatalogVisibility"] } | null>(null);
  let forecastFailure = $state("");

  /** What the daemon calculates: a catalogue object (comets move) or a fixed position. */
  const subject = $derived(target.catalogId ?? `${target.raDeg},${target.decDeg}`);
  const windowStart = $derived(night?.windowStart);

  $effect(() => {
    const key = subject;
    const start = windowStart;
    forecastFailure = "";
    if (!start) return;
    const { catalogId: id, raDeg, decDeg } = untrack(() => target);
    const controller = new AbortController();
    const get = (at?: string) =>
      unwrap(
        id
          ? api.GET("/catalog/objects/{id}/visibility", {
              params: { path: { id }, query: at ? { at } : {} },
              signal: controller.signal,
            })
          : api.GET("/sky/visibility", {
              params: { query: { raDeg, decDeg, ...(at ? { at } : {}) } },
              signal: controller.signal,
            }),
      );
    Promise.all([get(), get(start)]).then(
      ([live, chart]) => (forecast = { key, live, night: chart }),
      (error: unknown) => {
        if (!controller.signal.aborted) forecastFailure = problemText(error);
      },
    );
    return () => controller.abort();
  });

  const server = $derived(forecast && forecast.key === subject ? forecast : null);
  const curve = $derived<Sample[] | null>(server?.night.curve ?? null);

  const levelNow = (ms: number) => (server ? levelAt(server.live.curve, ms) : null);
  const level = $derived(levelNow(now));
  const seen = $derived(level ? visibility(level) : null);
  const refusal = $derived(slewRefusal({ ...mount, level }));
  const slewReason = $derived(refusal ? t(`targets.why.${refusal}`) : undefined);
  const moveCenterReason = $derived(slewReason ?? centerReason);

  const transit = $derived.by(() => {
    if (!curve || !night) return null;
    if (server?.night.transit) return Date.parse(server.night.transit);
    const top = curve.reduce((a, b) => (b.altitudeDeg > a.altitudeDeg ? b : a));
    return Date.parse(top.at);
  });
  const best = $derived(curve && night ? bestTime(curve, night) : null);
  const time = (ms: number | null) => (ms === null ? null : clock(ms, zone, locale.current));
  const moonDistance = $derived(server?.live.moonSeparationDeg ?? null);
  const summary = $derived(
    t("targets.chart.summary", {
      name: target.name,
      best: time(best) ?? t("targets.none"),
      transit: time(transit) ?? t("targets.none"),
    }),
  );

  let exposure = $state<number | null>(2);
  let tolerance = $state<number | null>(30);
  let sync = $state(true);
  let rotation = $state<number | null>(0);
  $effect(() => {
    rotation = target.rotationDeg ?? 0;
  });
  // A picture was taken over: show its framing at once, turned like the picture even when the
  // position is already saved with another angle.
  let framingOpen = $state(false);
  const picture = $derived(taken.at(target.raDeg, target.decDeg));
  $effect(() => {
    if (!picture) return;
    rotation = cameraAngle(picture);
    framingOpen = true;
  });

  async function move(kind: "slew" | "center") {
    const goal = target;
    const ok = await confirm({
      title: t(`targets.confirm.${kind}`, { name: goal.name }),
      message: t("targets.confirm.moves"),
      confirmLabel: t(`targets.action.${kind}`),
      cancelLabel: t("targets.cancel"),
      closeLabel: t("targets.close"),
    });
    if (!ok) return;
    // The sky and the mount moved on while the question was open.
    const again = goal.key === target.key ? slewRefusal({ ...mount, level: levelNow(Date.now()) }) : "unknown";
    if (again) {
      toast({ tone: "danger", text: t(`targets.why.${again}`) });
      return;
    }
    const position = { raDeg: goal.raDeg, decDeg: goal.decDeg, epoch: "j2000" as const };
    motion.start(kind, goal.name, async () =>
      (await unwrap(
        kind === "slew"
          ? api.POST("/devices/mount/slew", { body: { target: position, guard: true } })
          : api.POST("/observatory/center", {
              body: {
                target: position,
                capture: { exposureS: exposure ?? 2 },
                toleranceArcsec: tolerance ?? 30,
                sync,
                guard: true,
              },
            }),
      )) as Job,
    );
  }

  let saving = $state(false);
  async function save() {
    saving = true;
    try {
      await unwrap(
        api.POST("/targets", {
          body: {
            name: target.name.slice(0, 100),
            raDeg: target.raDeg,
            decDeg: target.decDeg,
            ...(target.catalogId ? { catalogObjectId: target.catalogId } : {}),
            ...(rotation ? { rotationDeg: rotation % 360 } : {}),
          },
        }),
      );
      toast({ tone: "success", text: t("targets.saved.done") });
    } catch (error) {
      toast({ tone: "danger", text: problemText(error) });
    } finally {
      saving = false;
    }
  }

  async function remove() {
    const favorite = target.favorite;
    if (!favorite) return;
    const ok = await confirm({
      title: t("targets.saved.removeQuestion", { name: favorite.name }),
      message: t("targets.saved.removeDetail"),
      confirmLabel: t("targets.saved.remove"),
      cancelLabel: t("targets.cancel"),
      closeLabel: t("targets.close"),
      danger: true,
    });
    if (!ok) return;
    saving = true;
    try {
      await unwrap(api.DELETE("/targets/{id}", { params: { path: { id: favorite.id } } }));
      if (target.key.startsWith("fav:")) navigate("/targets", { replace: true });
    } catch (error) {
      toast({ tone: "danger", text: problemText(error) });
    } finally {
      saving = false;
    }
  }

  // The capture screen keeps its settings here; only the name is changed.
  function capture() {
    let stored: Record<string, unknown> = {};
    try {
      stored = JSON.parse(loadSetting("ferrosky.capture") ?? "{}") as Record<string, unknown>;
    } catch {
      // Replaced.
    }
    storeSetting("ferrosky.capture", JSON.stringify({ ...stored, targetName: target.name }));
    navigate("/capture");
  }

  let containers = $state.raw<{ id: string; label: string }[]>([]);
  let container = $state("");
  let assigning = $state(false);

  function targetNodes(node: Schemas["Node"], out: { id: string; label: string }[] = []) {
    if (node.kind === "container.deepSkyObject" && node.id) {
      const name = node.params?.["name"];
      out.push({ id: node.id, label: typeof name === "string" && name ? name : t("targets.sequence.unnamed", { n: out.length + 1 }) });
    }
    for (const child of node.items ?? []) targetNodes(child, out);
    return out;
  }

  async function assign(id: string) {
    assigning = true;
    try {
      await unwrap(
        api.PUT("/sequencer/target", {
          body: { nodeId: id, name: target.name.slice(0, 200), target: { raDeg: target.raDeg, decDeg: target.decDeg, epoch: "j2000" } },
        }),
      );
      toast({ tone: "success", text: t("targets.sequence.done") });
      containers = [];
    } catch (error) {
      toast({ tone: "danger", text: problemText(error) });
    } finally {
      assigning = false;
      container = "";
    }
  }

  async function useInSequence() {
    assigning = true;
    try {
      const nodes = targetNodes((await unwrap(api.GET("/sequencer/tree"))).root);
      if (nodes.length === 0) toast({ tone: "warning", text: t("targets.sequence.none") });
      else if (nodes.length > 1) containers = nodes;
      else {
        const only = nodes[0] as { id: string; label: string };
        const ok = await confirm({
          title: t("targets.sequence.question"),
          message: t("targets.sequence.detail", { name: target.name, container: only.label }),
          confirmLabel: t("targets.sequence.replace"),
          cancelLabel: t("targets.cancel"),
          closeLabel: t("targets.close"),
        });
        if (ok) await assign(only.id);
      }
    } catch (error) {
      toast({ tone: "danger", text: problemText(error) });
    } finally {
      assigning = false;
    }
  }

  const write = $derived(writeReason ? { disabledReason: writeReason } : {});
  const object = $derived(target.object);
</script>

<div class="detail">
  <Button icon="chevron-left" class="back" onclick={() => navigate("/targets")}>{t("targets.back")}</Button>
  <Card title={target.name}>
    <div class="stack">
      {#if object}
        <p>{[object.id, object.objectType, object.constellation].filter(Boolean).join(", ")}</p>
      {/if}

      {#if seen}
        <p class="seen {seen}" data-testid="seen">
          <Badge label={t(`targets.seen.${seen}`)} tone={seen === "up" ? "success" : "danger"} />
          <span>{t("targets.seenNow", { alt: formatNumber(level?.altitudeDeg, 0), horizon: formatNumber(level?.horizonDeg, 0) })}</span>
        </p>
      {:else if !forecastFailure}
        <Skeleton label={t("targets.loading")} lines={1} />
      {/if}

      <div class="actions">
        <Button variant="primary" icon="target" {...moveCenterReason ? { disabledReason: moveCenterReason } : {}} onclick={() => void move("center")}>{t("targets.action.center")}</Button>
        <Button icon="mount" {...slewReason ? { disabledReason: slewReason } : {}} onclick={() => void move("slew")}>{t("targets.action.slew")}</Button>
      </div>
      {#if slewReason}<p class="why">{slewReason}</p>{:else if centerReason}<p class="why">{centerReason}</p>{/if}
      <details>
        <summary>{t("targets.centerOptions")}</summary>
        <div class="stack">
          <NumberInput label={t("targets.exposure")} bind:value={exposure} unit="s" min={0.1} max={600} invalidText={t("targets.invalidNumber")} />
          <NumberInput label={t("targets.tolerance")} bind:value={tolerance} unit="″" min={1} max={3600} invalidText={t("targets.invalidNumber")} />
          <Switch label={t("targets.sync")} help={t("targets.syncHelp")} bind:checked={sync} />
        </div>
      </details>

      <dl>
        <dt>{t("targets.ra")}</dt>
        <dd>{formatRa(target.raDeg)}</dd>
        <dt>{t("targets.dec")}</dt>
        <dd>{formatDec(target.decDeg)}</dd>
      </dl>
      <div class="stats">
        {#if object}
          <Stat label={t("targets.magnitude")} value={object.magnitude == null ? null : formatNumber(object.magnitude, 1)} missingText={t("targets.none")} />
          {#if object.surfaceBrightness != null}
            <Stat label={t("targets.surface")} value={formatNumber(object.surfaceBrightness, 1)} unit="mag/arcsec²" missingText={t("targets.none")} />
          {/if}
          <Stat label={t("targets.size")} value={object.sizeArcmin == null ? null : formatNumber(object.sizeArcmin, 1)} unit="′" missingText={t("targets.none")} />
        {/if}
        <Stat label={t("targets.best")} value={time(best)} missingText={curve ? t("targets.never") : t("targets.none")} />
        <Stat label={t("targets.transit")} value={time(transit)} missingText={t("targets.none")} />
        <Stat label={t("targets.moonDistance")} value={moonDistance === null ? null : formatNumber(moonDistance, 0)} unit="°" missingText={t("targets.none")} />
      </div>

      {#if curve && night}
        <AltitudeChart {curve} {night} {zone} {now} {transit} {summary} />
        {#if !target.catalogId}<p class="note">{t("targets.estimated")}</p>{/if}
      {:else if forecastFailure}
        <p role="alert">{forecastFailure}</p>
      {:else}
        <Skeleton label={t("targets.loading")} lines={4} />
      {/if}

      <div class="actions">
        {#if target.favorite}
          <Button variant="danger" busy={saving} {...write} onclick={() => void remove()}>{t("targets.saved.remove")}</Button>
        {:else}
          <Button icon="plus" busy={saving} {...write} onclick={() => void save()}>{t("targets.saved.add")}</Button>
        {/if}
        <Button icon="camera" onclick={capture}>{t("targets.useCapture")}</Button>
        <Button icon="sequence" busy={assigning} {...write} onclick={() => void useInSequence()}>{t("targets.useSequence")}</Button>
      </div>
      {#if containers.length > 0}
        <Select
          label={t("targets.sequence.choose")}
          bind:value={container}
          placeholder={t("targets.sequence.choose")}
          closeLabel={t("targets.close")}
          emptyText={t("targets.sequence.none")}
          options={containers.map((c) => ({ value: c.id, label: c.label }))}
          onchange={(id) => void assign(id)}
        />
      {/if}

      <details bind:open={framingOpen}>
        <summary>{t("targets.framing")}</summary>
        <Framing raDeg={target.raDeg} decDeg={target.decDeg} {picture} disabledReason={writeReason} bind:rotation />
      </details>
    </div>
  </Card>
</div>

<style>
  .detail,
  .stack {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
    min-width: 0;
  }
  .detail > :global(.back) {
    align-self: flex-start;
  }
  p {
    overflow-wrap: anywhere;
  }
  .seen {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-2);
    padding: var(--space-2);
    border-left: 4px solid var(--color-success);
    background: var(--color-raised);
  }
  .seen.below,
  .seen.hidden {
    border: var(--stroke-emphasis) solid var(--color-danger);
    border-left-width: 8px;
    font-weight: var(--weight-strong);
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-2);
  }
  .actions > :global(.fs-btn) {
    flex: 1 1 12rem;
  }
  dl {
    display: grid;
    grid-template-columns: auto 1fr;
    gap: var(--space-1) var(--space-3);
    margin: 0;
  }
  dd {
    margin: 0;
    font-variant-numeric: tabular-nums;
    font-weight: var(--weight-strong);
  }
  .stats {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(8rem, 1fr));
    gap: var(--space-3);
  }
  .why,
  .note {
    font-size: var(--text-caption);
  }
</style>
