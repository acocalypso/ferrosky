<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /*
   * The night scheduler: what it decided and why, tonight's simulated plan and the progress per
   * filter. The API has no start of its own: the plan is loaded as a sequence and started there.
   */
  import { api, unwrap, type Schemas } from "$core/api";
  import { formatDuration, formatNumber } from "$core/format";
  import { locale, problemText, t } from "$core/i18n.svelte";
  import { resource } from "$core/resource.svelte";
  import { session } from "$core/session.svelte";
  import { Button, Card, confirm, EmptyState, ErrorState, ProgressBar, Skeleton, TextInput, toast } from "$ui";
  import { clock, type Site, type Span } from "../targets/logic";
  import type { Live } from "./live.svelte";
  import NightChart from "./NightChart.svelte";
  import {
    askAt,
    chartRange,
    isVisit,
    leftOut,
    lines,
    marks,
    moonCurve,
    planned,
    risen,
    spanOf,
    type Curve,
    type Visit,
  } from "./nightplan";

  let { live, onloaded }: { live: Live; onloaded: () => void } = $props();

  const status = resource((signal) => unwrap(api.GET("/scheduler", { signal })), {
    topics: ["scheduler.decision", "scheduler.visit"],
  });
  const projects = resource(
    async (signal) => {
      const list = await unwrap(api.GET("/scheduler/projects", { signal }));
      const progress = await Promise.all(
        list.projects.map((stored) =>
          unwrap(api.GET("/scheduler/projects/{id}/progress", { params: { path: { id: stored.project.id ?? "" } }, signal })),
        ),
      );
      return list.projects.map((stored, i) => ({ project: stored.project, revision: stored.revision, progress: progress[i] ?? [] }));
    },
    { topics: ["scheduler.project", "scheduler.progress"] },
  );
  /* A simulation of the whole night: computed when the view opens and when projects change. */
  const plan = resource(async (signal) => (await unwrap(api.POST("/scheduler/preview", { body: {}, signal }))) as Schemas["Preview"], {
    topics: ["scheduler.project"],
  });

  const targets = $derived(
    new Map(
      (projects.data ?? []).flatMap(({ project }) =>
        project.targets.map((target) => [target.id ?? "", target.name] as const),
      ),
    ),
  );
  const nightTargets = $derived(plan.data ? planned(plan.data) : []);
  /** The colour of a target in the chart and the list. */
  const toneOf = (id: string) => Math.max(0, nightTargets.indexOf(id)) % 4;
  const visits = $derived((plan.data?.blocks ?? []).filter(isVisit));
  const frames = $derived(visits.reduce((sum, visit) => sum + count(visit), 0));
  const count = (visit: Visit) => visit.frames.reduce((sum, frame) => sum + Number(frame[1]), 0);

  interface Sky {
    night: Schemas["NightForecast"];
    curves: { id: string; curve: Curve }[];
    moon: Curve;
    range: Span;
    zone: string | null;
  }
  /** More curves than this are not worth the requests: the chart could not show them apart. */
  const MOST_CURVES = 12;
  let sky = $state.raw<Sky | null>(null);
  /* The chart is an extra: without it the list still says everything. */
  $effect(() => {
    const night = plan.data;
    const list = projects.data;
    if (!night || !list) return;
    const controller = new AbortController();
    const signal = controller.signal;
    void loadSky(night, list.map((entry) => entry.project), signal).then(
      (value) => (sky = value),
      () => {
        if (!signal.aborted) sky = null;
      },
    );
    return () => controller.abort();
  });

  async function loadSky(night: Schemas["Preview"], list: Schemas["Project"][], signal: AbortSignal): Promise<Sky | null> {
    const at = askAt(night);
    const [forecast, site, clockData] = await Promise.all([
      unwrap(api.GET("/night", { params: { query: { at } }, signal })),
      unwrap(api.GET("/site", { signal })),
      unwrap(api.GET("/system/time", { signal })),
    ]);
    const range = chartRange(night, forecast);
    if (!range) return null;
    const place: Site = { latitudeDeg: site.latitudeDeg ?? 0, longitudeDeg: site.longitudeDeg ?? 0, horizon: [] };
    const all = new Map(list.flatMap((project) => project.targets.map((target) => [target.id ?? "", target.coordinates] as const)));
    const curves = Promise.all(
      planned(night)
        .slice(0, MOST_CURVES)
        .flatMap((id) => {
          const position = all.get(id);
          return position ? [{ id, position }] : [];
        })
        .map(async ({ id, position }) => {
          const { raDeg, decDeg } = position;
          const query = { raDeg, decDeg, at: forecast.windowStart };
          const { curve } = await unwrap(api.GET("/sky/visibility", { params: { query }, signal }));
          return { id, curve: curve.map((s) => [Date.parse(s.at), s.altitudeDeg] as const) };
        }),
    );
    const fixes = Promise.all(
      [range.start, (range.start + range.end) / 2, range.end].map(async (ms) => {
        const query = { at: new Date(ms).toISOString() };
        const { bodies } = await unwrap(api.GET("/solar-system/bodies", { params: { query }, signal }));
        const moon = bodies.find((body) => body.name === "Moon");
        return moon ? [{ ms, ...moon.coordinates }] : [];
      }),
    );
    return {
      night: forecast,
      curves: await curves,
      moon: moonCurve((await fixes).flat(), place, range),
      range,
      zone: clockData.timezone ?? null,
    };
  }

  const zone = $derived(sky?.zone ?? null);
  const time = (value: string | number) => clock(typeof value === "number" ? value : Date.parse(value), zone, locale.current);
  const dark = $derived((sky?.night.darkWindows ?? []).map((w): Span => ({ start: Date.parse(w.start), end: Date.parse(w.end) })));
  /** When the Moon is up while it is dark. */
  const moonText = $derived.by(() => {
    if (!sky || sky.moon.length === 0) return [];
    const moon = sky.moon;
    const spans = dark.length > 0 ? dark : [sky.range];
    const night = { start: spans[0]!.start, end: spans.at(-1)!.end };
    const up = risen(moon, night).map((part) => ({ start: part[0]![0], end: part.at(-1)![0] }));
    if (up.length === 0) return [t("sequence.night.moonDown")];
    return up.map(({ start, end }) => {
      const from = time(start);
      const to = time(end);
      if (start > night.start) return end < night.end ? t("sequence.night.moonUp", { from, to }) : t("sequence.night.moonFrom", { from });
      return end < night.end ? t("sequence.night.moonUntil", { to }) : t("sequence.night.moonAll");
    });
  });
  const facts = $derived([
    ...(nightTargets.length > 0
      ? [t("sequence.night.targets", { count: nightTargets.length }), t("sequence.night.frames", { count: frames })]
      : []),
    ...(sky
      ? dark.length > 0
        ? [t("sequence.night.darkFrom", { from: time(dark[0]!.start), to: time(dark.at(-1)!.end) })]
        : [t("sequence.night.bright")]
      : []),
    ...moonText,
  ]);
  const without = $derived(plan.data && projects.data ? leftOut(plan.data, projects.data.map((entry) => entry.project)) : []);

  /** `40 × L 120 s, Meridian flip 23:05` */
  function details(visit: Visit): string {
    const goals = (projects.data ?? []).flatMap(({ project }) => project.targets).find((target) => target.id === visit.targetId)?.goals ?? [];
    return [
      ...visit.frames.map(([id, n]) => {
        const goal = goals.find((g) => g.id === id);
        const number = Number(n);
        return goal
          ? [`${formatNumber(number)} ×`, goal.filter ?? "", `${formatNumber(goal.exposureS)} s`].filter(Boolean).join(" ")
          : t("sequence.night.frames", { count: number });
      }),
      ...marks(visit)
        .filter((mark) => mark.kind === "flip")
        .map((mark) => `${t("sequence.night.chart.flip")} ${time(mark.ms)}`),
    ].join(", ");
  }

  const nightsOf = (id: string | undefined): string | null => {
    const nights = plan.data?.estimates.find((e) => e.projectId === id)?.nights;
    return nights ? t("sequence.night.nights", { count: nights }) : null;
  };

  async function deleteProject(project: Schemas["Project"], revision: string): Promise<void> {
    const id = project.id ?? "";
    const yes = await confirm({
      title: t("sequence.night.deleteProjectTitle"),
      message: t("sequence.night.deleteProjectMessage", { name: project.name }),
      confirmLabel: t("sequence.night.delete"),
      cancelLabel: t("sequence.cancel"),
      closeLabel: t("sequence.close"),
    });
    if (!yes) return;
    await change(async () => {
      const params = { path: { id }, header: { "If-Match": `"${revision}"` } };
      await unwrap(api.DELETE("/scheduler/projects/{id}", { params }));
      return t("sequence.night.planDeleted", { name: project.name });
    });
  }

  const targetName = (id: string) => targets.get(id) ?? t("sequence.night.unknownTarget");

  const outcome = $derived(status.data?.last);
  const reasonText = (reason: Schemas["RejectionRow"]["reason"]) =>
    reason.kind === "visibleLater"
      ? t("sequence.night.reject.visibleLater", { at: time(reason.at) })
      : t(`sequence.night.reject.${reason.kind}`);
  const why = $derived.by(() => {
    const decision = outcome?.decision;
    if (!decision) return t("sequence.night.noDecision");
    if (decision.kind === "done") return t("sequence.night.done");
    if (decision.kind === "wait") {
      return t("sequence.night.waitUntil", {
        reason: t(`sequence.night.wait.${decision.reason}`),
        time: time(decision.until),
      });
    }
    return t("sequence.night.exposing", {
      target: decision.targetName,
      filter: decision.filter ?? t("sequence.night.noFilter"),
      time: formatDuration(decision.exposureS),
    });
  });
  const rejected = $derived(
    (outcome?.rejections ?? [])
      .filter((row) => row.targetId && !row.goalId)
      // The plan above already says when these get their turn.
      .filter((row) => row.reason.kind !== "visibleLater" || !nightTargets.includes(row.targetId ?? ""))
      .map((row) => ({
        id: row.targetId ?? "",
        text: reasonText(row.reason),
      })),
  );

  const blocked = $derived(
    !session.can("control")
      ? t("sequence.needsControl")
      : session.phase !== "online"
        ? t("sequence.offline")
        : live.running
          ? t("sequence.library.running")
          : undefined,
  );
  let building = $state(false);

  async function load(): Promise<void> {
    const yes = await confirm({
      title: t("sequence.library.replaceTitle"),
      message: t("sequence.night.replace"),
      confirmLabel: t("sequence.night.load"),
      cancelLabel: t("sequence.cancel"),
      closeLabel: t("sequence.close"),
    });
    if (!yes) return;
    building = true;
    try {
      const doc = await unwrap(api.POST("/scheduler/build", { body: {} }));
      if (await live.replace(doc)) onloaded();
    } catch (error) {
      toast({ tone: "danger", text: problemText(error) });
    }
    building = false;
  }

  const plans = resource((signal) => unwrap(api.GET("/scheduler/plans", { signal })), {});
  let name = $state("");
  let working = $state(false);
  const locked = $derived(
    !session.can("control") ? t("sequence.needsControl") : session.phase !== "online" ? t("sequence.offline") : undefined,
  );

  /** Run one change of the saved plans; the lists are read again afterwards. */
  async function change(work: () => Promise<string>): Promise<void> {
    working = true;
    try {
      toast({ tone: "success", text: await work() });
    } catch (error) {
      toast({ tone: "danger", text: problemText(error) });
    }
    await Promise.all([plans.reload(), projects.reload(), plan.reload()]);
    working = false;
  }

  const savePlan = () =>
    change(async () => {
      const saved = await unwrap(api.POST("/scheduler/plans", { body: { name: name.trim() } }));
      name = "";
      return t("sequence.night.planSaved", { name: saved.name });
    });

  const loadPlan = (id: string, title: string) =>
    change(async () => {
      await unwrap(api.POST("/scheduler/plans/{id}/load", { params: { path: { id } } }));
      return t("sequence.night.planLoaded", { name: title });
    });

  const loadExample = () =>
    change(async () => {
      const body = { name: t("sequence.night.exampleName") };
      const saved = await unwrap(api.POST("/scheduler/plans/example", { body }));
      await unwrap(api.POST("/scheduler/plans/{id}/load", { params: { path: { id: saved.id } } }));
      return t("sequence.night.planLoaded", { name: saved.name });
    });

  async function deletePlan(id: string, title: string): Promise<void> {
    const yes = await confirm({
      title: t("sequence.night.deleteTitle"),
      message: t("sequence.night.deleteMessage", { name: title }),
      confirmLabel: t("sequence.night.delete"),
      cancelLabel: t("sequence.cancel"),
      closeLabel: t("sequence.close"),
    });
    if (!yes) return;
    await change(async () => {
      await unwrap(api.DELETE("/scheduler/plans/{id}", { params: { path: { id } } }));
      return t("sequence.night.planDeleted", { name: title });
    });
  }

  const percent = (value: number) => `${formatNumber(Math.round(value))} %`;
  const goalOf = (rows: Schemas["TargetProgress"][], target: string | undefined) =>
    rows.find((row) => row.targetId === target);
</script>

<div class="night">
  <div class="wide">
    <Card title={t("sequence.night.plan")}>
      {#if plan.data && projects.data}
        {#if visits.length === 0}
          <EmptyState title={t("sequence.night.nothing")} />
        {:else}
          <p class="facts">{#each facts as fact (fact)}<span>{fact}</span>{/each}</p>
          {#if sky}
            <NightChart range={sky.range} {visits} curves={sky.curves} moon={sky.moon} {dark} {zone} nameOf={targetName} {toneOf} />
          {/if}
          <ol>
            {#each lines(plan.data) as block (block.start)}
              <li>
                <span class="tabular">{time(spanOf(block).start)} - {time(spanOf(block).end)}</span>
                {#if block.kind === "visit"}
                  <span class="strong"><i class="tone{toneOf(block.targetId)}"></i>{targetName(block.targetId)}</span>
                  <span>{details(block)}</span>
                {:else}
                  <span class="muted">{t(`sequence.night.wait.${block.reason}`)}</span>
                {/if}
              </li>
            {/each}
          </ol>
        {/if}
        {#if without.length > 0}
          <details open={without.length <= 4}>
            <summary>{t("sequence.night.leftOut", { count: without.length })}</summary>
            <ul>
              {#each without as row (row.id)}
                <li><span class="strong">{row.name}</span>: {row.reason ? reasonText(row.reason) : t("sequence.night.noTurn")}</li>
              {/each}
            </ul>
          </details>
        {/if}
        <div class="row">
          <Button variant="primary" busy={building} disabledReason={blocked} disabled={projects.data.length === 0} onclick={() => void load()}>
            {t("sequence.night.load")}
          </Button>
          <Button variant="ghost" busy={plan.loading} onclick={() => void plan.reload()}>{t("sequence.night.refresh")}</Button>
        </div>
        <p class="muted">{t("sequence.night.loadHelp")}</p>
      {:else if plan.error}
        <ErrorState title={t("sequence.night.noPlan")} message={problemText(plan.error)} retryLabel={t("sequence.retry")} onretry={() => void plan.reload()} />
      {:else}
        <Skeleton label={t("sequence.loading")} lines={4} />
      {/if}
    </Card>
  </div>

  <Card title={t("sequence.night.now")}>
    {#if status.data}
      <p class="strong">{why}</p>
      {#if status.data.pinNext}<p>{t("sequence.night.pinned", { target: targetName(status.data.pinNext) })}</p>{/if}
      {#each status.data.skipped as id (id)}
        <p>{t("sequence.night.skipped", { target: targetName(id) })}</p>
      {/each}
      {#if rejected.length > 0}
        <details>
          <summary>{t("sequence.night.whyNot")}</summary>
          <ul>
            {#each rejected as row (row.id)}
              <li><span class="strong">{targetName(row.id)}</span>: {row.text}</li>
            {/each}
          </ul>
        </details>
      {/if}
    {:else if status.error}
      <ErrorState title={t("sequence.loadFailed")} message={problemText(status.error)} retryLabel={t("sequence.retry")} onretry={() => void status.reload()} />
    {:else}
      <Skeleton label={t("sequence.loading")} lines={2} />
    {/if}
  </Card>

  <Card title={t("sequence.night.plans")}>
    <p class="muted">{t("sequence.night.plansHelp")}</p>
    {#if plans.data}
      {#each plans.data as saved (saved.id)}
        <div class="saved">
          <span class="strong">{saved.name}</span>
          <span class="muted">{saved.targets.join(", ")}</span>
          <div class="row">
            <Button variant="secondary" busy={working} disabledReason={locked} onclick={() => void loadPlan(saved.id, saved.name)}>
              {t("sequence.night.loadPlan")}
            </Button>
            <Button variant="ghost" busy={working} disabledReason={locked} onclick={() => void deletePlan(saved.id, saved.name)}>
              {t("sequence.night.delete")}
            </Button>
          </div>
        </div>
      {:else}
        <p>{t("sequence.night.noPlans")}</p>
      {/each}
    {:else if plans.error}
      <ErrorState title={t("sequence.loadFailed")} message={problemText(plans.error)} retryLabel={t("sequence.retry")} onretry={() => void plans.reload()} />
    {:else}
      <Skeleton label={t("sequence.loading")} lines={2} />
    {/if}
    <TextInput label={t("sequence.night.planName")} bind:value={name} maxlength={200} />
    <Button
      variant="secondary"
      busy={working}
      disabledReason={locked ?? (projects.data?.length === 0 ? t("sequence.night.nothingToSave") : undefined)}
      disabled={name.trim() === ""}
      onclick={() => void savePlan()}
    >
      {t("sequence.night.savePlan")}
    </Button>
    <Button variant="secondary" busy={working} disabledReason={locked} onclick={() => void loadExample()}>
      {t("sequence.night.example")}
    </Button>
    <p class="muted">{t("sequence.night.exampleHelp")}</p>
  </Card>

  <Card title={t("sequence.night.projects")}>
    {#if projects.data}
      {#if projects.data.length === 0}
        <EmptyState title={t("sequence.night.noProjects")} message={t("sequence.night.noProjectsHelp")} />
      {/if}
      {#each projects.data as entry (entry.project.id)}
        <h3>{entry.project.name}</h3>
        {#if entry.project.enabled === false}
          <p class="muted">{t("sequence.node.disabled")}</p>
        {:else if nightsOf(entry.project.id)}
          <p class="muted">{nightsOf(entry.project.id)}</p>
        {/if}
        {#each entry.project.targets as target (target.id)}
          {const done = $derived(goalOf(entry.progress, target.id))}
          <p><span class="strong">{target.name}</span>{done ? `: ${percent(done.percent)}` : ""}</p>
          {#each target.goals as goal (goal.id)}
            {const row = $derived(done?.goals.find((g) => g.goalId === goal.id))}
            <ProgressBar
              label={`${goal.filter ?? t("sequence.night.noFilter")}, ${formatDuration(goal.exposureS)}`}
              value={row?.accepted ?? 0}
              max={goal.wanted}
              valueText={t("sequence.of", { n: row?.accepted ?? 0, m: goal.wanted })}
            />
          {/each}
        {/each}
        <div class="row">
          <Button
            variant="ghost"
            busy={working}
            disabledReason={locked}
            aria-label={t("sequence.night.deleteProject", { name: entry.project.name })}
            onclick={() => void deleteProject(entry.project, entry.revision)}
          >
            {t("sequence.night.delete")}
          </Button>
        </div>
      {/each}
      <p class="muted">{t("sequence.night.editDesktop")}</p>
    {:else if projects.error}
      <ErrorState title={t("sequence.loadFailed")} message={problemText(projects.error)} retryLabel={t("sequence.retry")} onretry={() => void projects.reload()} />
    {:else}
      <Skeleton label={t("sequence.loading")} lines={4} />
    {/if}
  </Card>
</div>

<style>
  .night {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(min(100%, 20rem), 1fr));
    gap: var(--space-section);
    align-items: start;
    overflow-wrap: anywhere;
  }

  ul,
  ol {
    list-style: none;
  }

  .wide {
    container-type: inline-size;
    grid-column: 1 / -1;
    min-width: 0;
  }

  .facts {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-1) var(--space-4);
    font-weight: var(--weight-strong);
  }

  ol {
    margin: var(--space-3) 0;
  }

  ol li {
    display: grid;
    grid-template-columns: 7.5rem minmax(0, 1fr);
    column-gap: var(--space-2);
    padding: var(--space-2) 0;
    border-bottom: var(--stroke-line) solid var(--color-line-subtle);
  }

  ol li > :nth-child(3) {
    grid-column: 2;
  }

  @container (min-width: 40rem) {
    ol li {
      grid-template-columns: 7.5rem minmax(0, 1fr) minmax(0, 2fr);
    }

    ol li > :nth-child(3) {
      grid-column: 3;
    }
  }

  i {
    display: inline-block;
    width: 0.75em;
    height: 0.75em;
    margin-right: var(--space-2);
    background: var(--color-chart-1);
  }

  i.tone1 {
    background: var(--color-chart-2);
  }

  i.tone2 {
    background: var(--color-chart-3);
  }

  i.tone3 {
    background: var(--color-success);
  }

  :global([data-theme="night"]) i.tone2 {
    background: var(--color-chart-1);
  }

  :global([data-theme="night"]) i.tone3 {
    background: var(--color-chart-2);
  }

  .saved {
    display: flex;
    flex-direction: column;
    padding: var(--space-2) 0;
    border-bottom: var(--stroke-line) solid var(--color-line-subtle);
  }

  .row {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-2);
  }

  h3 {
    font-size: var(--text-section);
  }

  .strong {
    font-weight: var(--weight-strong);
  }

  .muted {
    color: var(--color-ink-muted);
  }
</style>
