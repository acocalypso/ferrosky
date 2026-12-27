<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* New versions of Ferrosky: what changed, installing one, and how the last update ended. */
  import { api, unwrap } from "$core/api";
  import { formatBytes, formatDateTime, formatNumber } from "$core/format";
  import { problemText, t } from "$core/i18n.svelte";
  import { runJob, type Job, type JobRun } from "$core/jobs.svelte";
  import { resource } from "$core/resource.svelte";
  import { session } from "$core/session.svelte";
  import { Button, Card, confirm, ProgressBar, Segmented, Switch } from "$ui";
  import { blocked, done, fail, known } from "./common";
  import { IN_APP } from "$core/daemon";
  import AppUpdate from "./AppUpdate.svelte";
  import Load from "./Load.svelte";
  import { notes } from "./notes";

  const info = resource((signal) => unwrap(api.GET("/system/update", { signal })), {
    topics: ["update.changed", "job.finished"],
  });
  let run = $state.raw<JobRun | null>(null);
  let checking = $state(false);

  // Someone else may have started the update, or this page was opened again.
  $effect(() => {
    const controller = new AbortController();
    const query = { kind: "update.install", state: "running" as const };
    unwrap(api.GET("/jobs", { params: { query }, signal: controller.signal })).then(
      ({ items }) => items[0] && !run && follow(async () => items[0] as Job),
      () => {},
    );
    return () => controller.abort();
  });

  function follow(start: () => Promise<Job>): void {
    run = runJob(start);
  }

  const installing = $derived(run?.running && run.progress?.message === "installing");
  // The daemon restarts during an update and forgets the job: its report says how it ended.
  const failure = $derived(run?.state === "failed" && run.error?.status !== 404 ? run.error : null);

  async function check(): Promise<void> {
    checking = true;
    try {
      const { available } = await unwrap(api.POST("/system/update/check"));
      if (!available) done(t("system.update.current"));
    } catch (error) {
      fail(error);
    } finally {
      checking = false;
      void info.reload();
    }
  }

  type Settings = { daily: boolean; channel?: "stable" | "beta" | undefined };
  async function change(settings: Settings): Promise<void> {
    checking = settings.channel !== undefined;
    try {
      await unwrap(api.PUT("/system/update", { body: settings }));
    } catch (error) {
      fail(error);
    } finally {
      checking = false;
    }
    await info.reload();
  }

  async function install(version: string): Promise<void> {
    const yes = await confirm({
      title: t("system.update.ask", { version }),
      message: t("system.update.askText"),
      confirmLabel: t("system.update.install", { version }),
      cancelLabel: t("system.cancel"),
      closeLabel: t("system.close"),
    });
    if (yes) follow(() => unwrap(api.POST("/system/update/install", { body: { version } })));
  }
</script>

{#if IN_APP}<AppUpdate />{/if}
<Load res={info}>
  {#snippet children(data)}
    {const next = $derived(data.available)}
    <Card title={next ? t("system.update.available", { version: next.version }) : t("system.update.installed", { version: data.installedVersion })}>
      <div class="body">
        {#if next}
          <p>
            {t("system.update.facts", { installed: data.installedVersion, date: formatDateTime(next.published) })}
            {#if next.sizeBytes != null}{t("system.update.size", { size: formatBytes(next.sizeBytes) })}{/if}
          </p>
        {:else if !data.configured}
          <p>{t("system.update.noSource")}</p>
        {:else if data.checkedAt}
          <p>{t("system.update.checked", { date: formatDateTime(data.checkedAt) })}</p>
        {/if}
        {#if data.checkError && data.configured}
          <p class="problem">{known(`core.error.${data.checkError}`, t("system.failed"))}</p>
        {/if}

        <div aria-live="polite">
          {#if run?.running}
            {#if session.phase !== "online"}
              <ProgressBar label={t("system.update.restarting")} />
            {:else}
              <ProgressBar
                label={installing ? t("system.update.installing") : t("system.update.downloading")}
                value={installing ? null : run.progress?.fraction}
                valueText={installing || run.progress?.fraction == null ? undefined : `${formatNumber(run.progress.fraction * 100, 0)} %`}
              />
            {/if}
          {:else if failure}
            <p class="problem">{problemText(failure)}</p>
          {:else if data.last}
            <p class={{ problem: data.last.outcome !== "installed" }}>
              {t(`system.update.last.${data.last.outcome}`, { version: data.last.version, from: data.last.from, date: formatDateTime(data.last.at) })}
              {#if data.last.outcome === "failed" && data.last.reason}{known(`core.error.${data.last.reason}`, "")}{/if}
            </p>
          {/if}
        </div>

        <div class="actions">
          {#if run?.running}
            {#if !installing}
              <Button onclick={() => run?.cancel().catch(fail)}>{t("system.cancel")}</Button>
            {/if}
          {:else if next && data.method === "daemon" && next.sizeBytes != null}
            <Button variant="primary" disabledReason={blocked("admin")} onclick={() => void install(next.version)}>
              {t("system.update.install", { version: next.version })}
            </Button>
          {/if}
          {#if data.configured && !run?.running}
            <Button busy={checking} disabledReason={blocked("control")} onclick={() => void check()}>{t("system.update.check")}</Button>
          {/if}
        </div>
        {#if next && data.method !== "daemon"}
          <p>
            {t(`system.update.how.${data.method}`)}
            {#if next.page}<a href={next.page} target="_blank" rel="noreferrer">{t("system.update.page")}</a>{/if}
          </p>
        {:else if next && next.sizeBytes == null}
          <p>{t("core.error.update-no-package")}</p>
        {/if}
      </div>
    </Card>

    {#if next && next.changes.length > 0}
      <Card title={t("system.update.changes")}>
        <div class="notes">
          {#each next.changes as change (change.version)}
            {#if next.changes.length > 1}<h4>{change.version}</h4>{/if}
            {#each notes(change.notes) as note, i (i)}
              {#if note.kind === "heading"}<p><strong>{note.text}</strong></p>
              {:else}<p class={note.kind}>{note.text}</p>{/if}
            {/each}
          {/each}
        </div>
      </Card>
    {/if}

    {#if data.configured}
      {#if data.channel}
        <Segmented
          label={t("system.update.channel")}
          help={t("system.update.channelHelp")}
          options={[
            { value: "stable", label: t("system.update.channel.stable") },
            { value: "beta", label: t("system.update.channel.beta") },
          ]}
          disabledReason={blocked("admin")}
          bind:value={
            () => data.channel ?? "",
            (channel) => void change({ daily: data.daily, channel: channel as Settings["channel"] })
          }
        />
      {/if}
      <Switch
        label={t("system.update.daily")}
        help={t("system.update.dailyHelp")}
        checked={data.daily}
        disabledReason={blocked("admin")}
        onchange={(on) => void change({ daily: on })}
      />
    {/if}
  {/snippet}
</Load>

<style>
  .body,
  .notes {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
    max-width: 72ch;
    overflow-wrap: anywhere;
  }

  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-2);
  }

  .problem {
    color: var(--color-danger);
  }

  .item {
    display: list-item;
    margin-left: var(--space-4);
  }

  h4 {
    margin: 0;
  }
</style>
