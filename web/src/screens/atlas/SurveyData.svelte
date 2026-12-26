<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* The survey pictures on the daemon's computer, for nights without internet. */
  import { api, unwrap } from "$core/api";
  import { formatBytes, formatNumber } from "$core/format";
  import { problemText, t } from "$core/i18n.svelte";
  import { runJob, type Job, type JobRun } from "$core/jobs.svelte";
  import { resource } from "$core/resource.svelte";
  import { session } from "$core/session.svelte";
  import { Button, ErrorState, ProgressBar, Select, Skeleton, confirm, toast } from "$ui";

  const status = resource((signal) => unwrap(api.GET("/surveys/downloads", { signal })), {
    topics: ["job.created", "job.finished"],
  });
  let run = $state.raw<JobRun | null>(null);
  let order = $state("3");
  let cancelling = $state(false);

  // Also a download that another client started.
  $effect(() => {
    const id = status.data?.active;
    if (!id || run?.running) return;
    follow(() => unwrap(api.GET("/jobs/{id}", { params: { path: { id } } })));
  });

  function follow(start: () => Promise<Job>) {
    cancelling = false;
    const mine = runJob(start);
    run = mine;
    mine.done.then(
      () => void status.reload(),
      () => void status.reload(),
    );
  }

  const levels = $derived(status.data?.levels ?? []);
  const installed = $derived(levels.filter((level) => level.present >= level.total).at(-1) ?? null);
  const level = $derived(levels.find((each) => String(each.order) === order) ?? null);
  /** Kept free by the daemon. */
  const RESERVE = 128 * 1024 * 1024;
  const reason = $derived(
    session.phase !== "online"
      ? t("targets.why.offline")
      : !session.can("admin")
        ? t("atlas.data.admin")
        : level && level.present >= level.total
          ? t("atlas.data.complete")
          : level && status.data?.free != null && level.needed + RESERVE > status.data.free
            ? t("atlas.data.space", { needed: formatBytes(level.needed + RESERVE), free: formatBytes(status.data.free) })
            : undefined,
  );
  const partial = $derived(Boolean(level && level.present > (installed?.present ?? 0) && level.present < level.total));

  const download = () =>
    follow(async () => (await unwrap(api.POST("/surveys/downloads", { body: { order: Number(order) } }))) as Job);

  async function remove() {
    const ok = await confirm({
      title: t("atlas.data.deleteQuestion"),
      message: t("atlas.data.deleteDetail"),
      confirmLabel: t("atlas.data.delete"),
      cancelLabel: t("targets.cancel"),
      closeLabel: t("targets.close"),
      danger: true,
    });
    if (ok) follow(async () => (await unwrap(api.DELETE("/surveys/downloads"))) as Job);
  }
  async function cancel() {
    cancelling = true;
    try {
      await run?.cancel();
    } catch (error) {
      cancelling = false;
      toast({ tone: "danger", text: problemText(error) });
    }
  }
</script>

{#if status.data}
  <div class="data">
    <p>{t("atlas.data.help")}</p>
    <dl>
      <dt>{t("atlas.data.installed")}</dt>
      <dd>{installed ? t("atlas.data.upTo", { order: installed.order, size: formatBytes(status.data.bytes) }) : status.data.bytes > 0 ? formatBytes(status.data.bytes) : t("atlas.data.nothing")}</dd>
      {#if status.data.free != null}
        <dt>{t("atlas.data.free")}</dt>
        <dd>{formatBytes(status.data.free)}</dd>
      {/if}
    </dl>
    {#if run?.running}
      <ProgressBar
        label={cancelling ? t("targets.motion.cancelling") : t("atlas.data.running")}
        value={run.progress?.fraction ?? null}
        {...run.progress?.fraction != null ? { valueText: `${formatNumber(run.progress.fraction * 100, 0)} %` } : {}}
      />
      <Button icon="stop" busy={cancelling} onclick={() => void cancel()}>{t("atlas.data.cancel")}</Button>
    {:else}
      {#if run?.state === "failed"}<p role="alert">{t("atlas.data.failed", { error: problemText(run.error) })}</p>{/if}
      {#if run?.state === "cancelled"}<p role="status">{t("atlas.data.cancelled")}</p>{/if}
      <Select
        label={t("atlas.data.order")}
        bind:value={order}
        placeholder=""
        closeLabel={t("targets.close")}
        emptyText=""
        options={levels.map((each) => ({
          value: String(each.order),
          label:
            each.present >= each.total
              ? t("atlas.data.levelDone", { order: each.order })
              : t("atlas.data.level", { order: each.order, size: formatBytes(each.needed) }),
        }))}
      />
      <Button icon="download" {...reason ? { disabledReason: reason } : {}} onclick={download}>{t(partial ? "atlas.data.resume" : "atlas.data.download")}</Button>
      {#if reason}<p class="note">{reason}</p>{/if}
      {#if status.data.bytes > 0 && session.can("admin")}
        <Button variant="danger" onclick={() => void remove()}>{t("atlas.data.delete")}</Button>
      {/if}
    {/if}
  </div>
{:else if status.error}
  <ErrorState title={t("atlas.data.unknown")} message={problemText(status.error)} retryLabel={t("targets.retry")} onretry={() => void status.reload()} />
{:else}
  <Skeleton label={t("targets.loading")} lines={3} />
{/if}

<style>
  .data {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
  }
  dl {
    display: grid;
    grid-template-columns: auto 1fr;
    gap: var(--space-1) var(--space-3);
  }
  dd {
    font-weight: var(--weight-strong);
  }
  .note {
    font-size: var(--text-caption);
  }
</style>
