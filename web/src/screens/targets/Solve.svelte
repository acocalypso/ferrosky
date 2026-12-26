<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* Plate solve the newest image; optionally sync the mount to the answer. */
  import { api, unwrap, type Schemas } from "$core/api";
  import { formatDateTime, formatDec, formatNumber, formatRa } from "$core/format";
  import { problemText, t } from "$core/i18n.svelte";
  import { runJob, type Job, type JobRun } from "$core/jobs.svelte";
  import { resource } from "$core/resource.svelte";
  import { Button, Card, ProgressBar, confirm, toast } from "$ui";
  import { separationDeg, type Position } from "./logic";

  interface Props {
    /** Why solving or syncing cannot be done now. */
    disabledReason: string | undefined;
    syncReason: string | undefined;
    /** The chosen target, to show how far off the image is. */
    target: Position | null;
    zone: string | null;
  }
  let { disabledReason, syncReason, target, zone }: Props = $props();

  const images = resource(
    (signal) => unwrap(api.GET("/images", { params: { query: { limit: 1 } }, signal })),
    { topics: ["image.captured", "image.saved", "image.deleted"] },
  );
  const solvers = resource((signal) => unwrap(api.GET("/platesolve/solvers", { signal })), {
    topics: ["platesolve.solversChanged"],
  });
  const last = $derived(images.data?.items[0]);

  let run = $state.raw<JobRun | null>(null);
  let syncing = $state(false);
  const solution = $derived(
    run?.state === "succeeded" ? (run.job?.result as unknown as Schemas["PlateSolveResult"]) : null,
  );
  const reason = $derived(
    disabledReason ??
      (solvers.data && solvers.data.configured.length === 0
        ? t("targets.why.solver")
        : images.data && !last
          ? t("targets.solve.noImage")
          : undefined),
  );

  function solve() {
    const id = last?.id;
    if (!id) return;
    run = runJob(async () => (await unwrap(api.POST("/platesolve/solve", { body: { imageId: id } }))) as Job);
  }

  async function sync() {
    if (!solution) return;
    const position = solution.center;
    const ok = await confirm({
      title: t("targets.solve.syncQuestion"),
      message: t("targets.solve.syncDetail", { ra: formatRa(position.raDeg), dec: formatDec(position.decDeg) }),
      confirmLabel: t("targets.solve.sync"),
      cancelLabel: t("targets.cancel"),
      closeLabel: t("targets.close"),
    });
    if (!ok) return;
    syncing = true;
    try {
      await unwrap(api.POST("/devices/mount/sync", { body: { target: position } }));
      toast({ tone: "success", text: t("targets.solve.synced") });
    } catch (error) {
      toast({ tone: "danger", text: problemText(error) });
    } finally {
      syncing = false;
    }
  }
</script>

<Card title={t("targets.solve")}>
  <div class="solve">
    <p>{last ? t("targets.solve.last", { what: [last.targetName || last.fileName?.split(/[\\/]/).pop(), formatDateTime(last.capturedAt, zone)].filter(Boolean).join(", ") }) : images.data ? t("targets.solve.noImage") : t("targets.loading")}</p>
    {#if run?.running}
      <ProgressBar label={t("targets.solve.running")} />
      <Button icon="stop" onclick={() => void run?.cancel().catch((e: unknown) => toast({ tone: "danger", text: problemText(e) }))}>{t("targets.solve.cancel")}</Button>
    {:else}
      <Button icon="search" {...reason ? { disabledReason: reason } : {}} onclick={solve}>{t("targets.solve.start")}</Button>
    {/if}
    {#if solution}
      <dl data-testid="solution">
        <dt>{t("targets.ra")}</dt>
        <dd>{formatRa(solution.center.raDeg)}</dd>
        <dt>{t("targets.dec")}</dt>
        <dd>{formatDec(solution.center.decDeg)}</dd>
        <dt>{t("targets.solve.angle")}</dt>
        <dd>{formatNumber(solution.positionAngleDeg, 1)}°</dd>
        <dt>{t("targets.solve.scale")}</dt>
        <dd>{formatNumber(solution.scaleXArcsecPerPx, 2)}″</dd>
        <dt>{t("targets.solve.solver")}</dt>
        <dd>{solution.solver}</dd>
        {#if target}
          <dt>{t("targets.solve.offset")}</dt>
          <dd>{formatNumber(separationDeg(target, solution.center) * 60, 1)}′</dd>
        {/if}
      </dl>
      <Button busy={syncing} {...syncReason ? { disabledReason: syncReason } : {}} onclick={() => void sync()}>{t("targets.solve.sync")}</Button>
    {:else if run?.state === "failed"}
      <p role="alert">{problemText(run.error)}</p>
    {:else if run?.state === "cancelled"}
      <p role="status">{t("targets.solve.cancelled")}</p>
    {/if}
  </div>
</Card>

<style>
  .solve {
    display: flex;
    flex-direction: column;
    gap: var(--space-2);
  }
  p,
  dd {
    overflow-wrap: anywhere;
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
  }
</style>
