<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /*
   * The night scheduler: what it decided and why, tonight's simulated plan and the progress per
   * filter. The API has no start of its own: the plan is loaded as a sequence and started there.
   */
  import { api, unwrap, type Schemas } from "$core/api";
  import { formatDuration, formatNumber, formatTime } from "$core/format";
  import { problemText, t } from "$core/i18n.svelte";
  import { resource } from "$core/resource.svelte";
  import { session } from "$core/session.svelte";
  import { Button, Card, confirm, EmptyState, ErrorState, ProgressBar, Skeleton, TextInput, toast } from "$ui";
  import type { Live } from "./live.svelte";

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
      return list.projects.map((stored, i) => ({ project: stored.project, progress: progress[i] ?? [] }));
    },
    { topics: ["scheduler.project", "scheduler.progress"] },
  );
  /* A simulation of the whole night: computed when the view opens and when projects change. */
  const plan = resource((signal) => unwrap(api.POST("/scheduler/preview", { body: {}, signal })), {
    topics: ["scheduler.project"],
  });

  const targets = $derived(
    new Map(
      (projects.data ?? []).flatMap(({ project }) =>
        project.targets.map((target) => [target.id ?? "", target.name] as const),
      ),
    ),
  );
  const targetName = (id: string) => targets.get(id) ?? t("sequence.night.unknownTarget");

  const outcome = $derived(status.data?.last);
  const why = $derived.by(() => {
    const decision = outcome?.decision;
    if (!decision) return t("sequence.night.noDecision");
    if (decision.kind === "done") return t("sequence.night.done");
    if (decision.kind === "wait") {
      return t("sequence.night.waitUntil", {
        reason: t(`sequence.night.wait.${decision.reason}`),
        time: formatTime(decision.until),
      });
    }
    return t("sequence.night.exposing", {
      target: decision.target_name,
      filter: decision.filter ?? t("sequence.night.noFilter"),
      time: formatDuration(decision.exposure_s),
    });
  });
  const rejected = $derived(
    (outcome?.rejections ?? [])
      .filter((row) => row.targetId && !row.goalId)
      .map((row) => ({
        id: row.targetId ?? "",
        text:
          row.reason.kind === "visibleLater"
            ? t("sequence.night.reject.visibleLater", { at: formatTime(row.reason.at) })
            : t(`sequence.night.reject.${row.reason.kind}`),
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
    <Button busy={building} disabledReason={blocked} disabled={projects.data?.length === 0} onclick={() => void load()}>
      {t("sequence.night.load")}
    </Button>
    <p class="muted">{t("sequence.night.loadHelp")}</p>
  </Card>

  <Card title={t("sequence.night.plan")}>
    {#if plan.data}
      {#if plan.data.blocks.length === 0}
        <EmptyState title={t("sequence.night.nothing")} />
      {:else}
        <ol>
          {#each plan.data.blocks as block, i (i)}
            <li>
              <span class="tabular">{formatTime(block.start)} - {formatTime(block.end)}</span>
              {#if block.kind === "visit"}
                <span class="strong">{targetName(block.target_id)}</span>
                <span class="muted">{t("sequence.night.frames", { count: block.frames.reduce((sum, frame) => sum + Number(frame[1]), 0) })}</span>
              {:else}
                <span>{t(`sequence.night.wait.${block.reason}`)}</span>
              {/if}
            </li>
          {/each}
        </ol>
      {/if}
      <Button variant="ghost" busy={plan.loading} onclick={() => void plan.reload()}>{t("sequence.night.refresh")}</Button>
    {:else if plan.error}
      <ErrorState title={t("sequence.night.noPlan")} message={problemText(plan.error)} retryLabel={t("sequence.retry")} onretry={() => void plan.reload()} />
    {:else}
      <Skeleton label={t("sequence.loading")} lines={4} />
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
    <TextInput label={t("sequence.night.planName")} bind:value={name} />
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
        {#if entry.project.enabled === false}<p class="muted">{t("sequence.node.disabled")}</p>{/if}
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

  ol li {
    display: flex;
    flex-direction: column;
    padding: var(--space-2) 0;
    border-bottom: var(--stroke-line) solid var(--color-line-subtle);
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
