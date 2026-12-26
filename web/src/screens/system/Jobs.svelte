<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import { ApiProblem, api, unwrap, type Schemas } from "$core/api";
  import { formatDateTime, formatNumber } from "$core/format";
  import { problemText, t } from "$core/i18n.svelte";
  import { resource } from "$core/resource.svelte";
  import { Badge, Button, Card, ProgressBar } from "$ui";
  import { blocked, deviceName, fail, jobName } from "./common";
  import Load from "./Load.svelte";

  type Job = Schemas["Job"];

  const jobs = resource(
    async (signal) => (await unwrap(api.GET("/jobs", { params: { query: { limit: 100 } }, signal }))).items,
    {
      topics: ["job.created", "job.progress", "job.finished"],
      reduce: (items, event) => {
        const id = event.data.id;
        if (event.topic === "job.progress") {
          return items.map((j) =>
            j.id === id && active(j) ? { ...j, progress: event.data.progress as Job["progress"] } : j,
          );
        }
        const job = event.data as unknown as Job;
        if (items.some((j) => j.id === id)) {
          // A late `created` must not revive a finished job.
          return event.topic === "job.created" ? items : items.map((j) => (j.id === id ? job : j));
        }
        return [job, ...items].slice(0, 100);
      },
    },
  );

  const active = (job: Job) => job.state === "running" || job.state === "queued";
  const running = $derived((jobs.data ?? []).filter(active));
  const recent = $derived((jobs.data ?? []).filter((j) => !active(j)));
  let cancelling = $state<Record<string, boolean>>({});
  let shown = $state(20);

  async function cancel(job: Job) {
    cancelling[job.id] = true;
    try {
      await unwrap(api.DELETE("/jobs/{id}", { params: { path: { id: job.id } } }));
    } catch (error) {
      cancelling[job.id] = false;
      fail(error);
    }
  }

  const reason = (job: Job) => problemText(ApiProblem.from(job.error?.status ?? 500, job.error));
  const tone = { succeeded: "success", failed: "danger", cancelled: "warning", running: "info", queued: "neutral" } as const;
</script>

{#snippet row(job: Job)}
  <li>
    <div class="head">
      <strong>{jobName(job.kind)}</strong>
      <Badge label={t(`system.job.${job.state}`)} tone={tone[job.state]} />
    </div>
    <p class="muted">
      {formatDateTime(job.startedAt ?? job.createdAt)}{#if job.resources.length}, {job.resources.map(deviceName).join(", ")}{/if}
    </p>
    {#if active(job)}
      {const fraction = $derived(job.progress.fraction)}
      <ProgressBar
        label={job.progress.message ?? t("system.job.working")}
        value={fraction}
        valueText={fraction == null ? undefined : `${formatNumber(fraction * 100, 0)} %`}
      />
      <Button busy={cancelling[job.id] ?? false} disabledReason={blocked("control")} onclick={() => void cancel(job)}>
        {t("system.job.cancel", { job: jobName(job.kind) })}
      </Button>
    {/if}
    {#if job.state === "failed"}<p class="problem">{reason(job)}</p>{/if}
  </li>
{/snippet}

<Load res={jobs}>
  {#snippet children()}
    <div class="grid">
      <Card title={t("system.job.runningTitle")} level={3}>
        {#if running.length}<ul>{#each running as job (job.id)}{@render row(job)}{/each}</ul>
        {:else}<p>{t("system.job.noneRunning")}</p>{/if}
      </Card>
      <Card title={t("system.job.recentTitle")} level={3}>
        {#if recent.length}<ul>{#each recent.slice(0, shown) as job (job.id)}{@render row(job)}{/each}</ul>
        {:else}<p>{t("system.job.noneRecent")}</p>{/if}
        {#if recent.length > shown}<Button onclick={() => (shown += 20)}>{t("system.more")}</Button>{/if}
        <p class="muted">{t("system.job.retention")}</p>
      </Card>
    </div>
  {/snippet}
</Load>

<style>
  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(min(100%, 22rem), 1fr));
    gap: var(--space-section);
    align-items: start;
  }

  ul {
    list-style: none;
  }

  li {
    display: flex;
    flex-direction: column;
    gap: var(--space-2);
    padding-block: var(--space-3);
    border-bottom: var(--stroke-line) solid var(--color-line-subtle);
    overflow-wrap: anywhere;
  }

  .head {
    display: flex;
    flex-wrap: wrap;
    justify-content: space-between;
    gap: var(--space-2);
  }

  .muted {
    color: var(--color-ink-muted);
  }

  .problem {
    color: var(--color-danger);
  }
</style>
