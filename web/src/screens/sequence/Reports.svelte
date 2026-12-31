<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* Night reports: the choice of the night and what can be done with it. The night is in the address. */
  import { api, image, unwrap, type Schemas } from "$core/api";
  import { IN_APP } from "$core/daemon";
  import { canSave, saveFile } from "$core/file";
  import { formatDateTime } from "$core/format";
  import { locale, problemText, t } from "$core/i18n.svelte";
  import { runJob } from "$core/jobs.svelte";
  import { resource } from "$core/resource.svelte";
  import { navigate, route } from "$core/router.svelte";
  import { Button, confirm, EmptyState, ErrorState, IconButton, Select, Skeleton, toast } from "$ui";
  import { blocked, done, fail } from "../system/common";
  import Report from "./Report.svelte";
  import { fileName, neighbour, NIGHTS } from "./reports";

  type Night = Schemas["ReportSummary"];

  const list = resource(
    async (signal) => {
      const [reports, channels] = await Promise.all([
        unwrap(api.GET("/notifications/reports", { params: { query: { limit: NIGHTS } }, signal })),
        unwrap(api.GET("/notifications/channels", { signal })),
      ]);
      return { nights: reports.items, sends: channels.items.some((channel) => channel.enabled) };
    },
    { topics: ["report.created"] },
  );
  const clockData = resource((signal) => unwrap(api.GET("/system/time", { signal })));
  const zone = $derived(clockData.data?.timezone ?? null);

  const nights = $derived(list.data?.nights ?? []);
  const wanted = $derived(route.query.get("id"));
  const at = $derived(Math.max(0, nights.findIndex((night) => night.id === wanted)));
  const chosen = $derived(nights[at]);
  const nameOf = (night: Night) => [formatDateTime(night.openedAt, zone), ...night.targets].join(", ");
  const show = (id: string | undefined) =>
    navigate(id ? `/sequence/reports?id=${id}` : "/sequence/reports", { replace: true });

  const HTML = "text/html";
  const saves = canSave("night.html", HTML);
  const page = (night: Night) => image(`/notifications/reports/${night.id}?format=html&lang=${locale.current}`);

  /** The action that runs. */
  let busy = $state("");
  async function act(what: string, work: () => Promise<unknown>): Promise<void> {
    busy = what;
    try {
      await work();
    } catch (error) {
      fail(error);
    } finally {
      busy = "";
    }
  }
  const busyWith = (what: string) => ({ busy: busy === what, disabled: busy !== "" && busy !== what });

  function openPage(night: Night): void {
    // Opened before the request: later the browser would take it for an unwanted window.
    const tab = window.open("", "_blank");
    if (!tab) {
      toast({ tone: "warning", text: t("sequence.reports.openBlocked") });
      return;
    }
    tab.opener = null;
    tab.document.title = t("sequence.reports.loading");
    // An empty page is white, which would blind at night.
    tab.document.documentElement.style.background = getComputedStyle(document.documentElement).backgroundColor;
    void act("open", async () => {
      try {
        const url = URL.createObjectURL(await page(night));
        tab.location.replace(url);
        setTimeout(() => URL.revokeObjectURL(url), 60_000);
      } catch (error) {
        tab.close();
        throw error;
      }
    });
  }

  const save = (night: Night) =>
    act("save", async () => {
      const file = new File([await page(night)], fileName(night.openedAt, zone), { type: HTML });
      if (await saveFile(file)) done(t("sequence.reports.saved"));
    });

  const send = (night: Night) =>
    act("send", async () => {
      const job = await runJob(() =>
        unwrap(api.POST("/notifications/reports/{id}/send", { params: { path: { id: night.id } }, body: {} })),
      ).done;
      const { delivered, failed } = job.result as { delivered: unknown[]; failed: unknown[] };
      toast({
        tone: failed.length > 0 ? "warning" : "success",
        text: t("sequence.reports.sent", { delivered: delivered.length, failed: failed.length }),
      });
    });

  async function remove(night: Night): Promise<void> {
    const yes = await confirm({
      title: t("sequence.reports.deleteTitle"),
      message: `${nameOf(night)}. ${t("sequence.reports.deleteText")}`,
      confirmLabel: t("sequence.reports.delete"),
      cancelLabel: t("sequence.reports.keep"),
      closeLabel: t("sequence.close"),
      danger: true,
    });
    if (!yes) return;
    await act("delete", async () => {
      await unwrap(api.DELETE("/notifications/reports/{id}", { params: { path: { id: night.id } } }));
      show(neighbour(nights, night.id)?.id);
      await list.reload();
    });
  }

  async function closeNight(): Promise<void> {
    const yes = await confirm({
      title: t("sequence.reports.closeTitle"),
      message: t("sequence.reports.closeText"),
      confirmLabel: t("sequence.reports.close"),
      cancelLabel: t("sequence.reports.closeKeep"),
      closeLabel: t("sequence.close"),
    });
    if (!yes) return;
    await act("close", async () => {
      const report = await unwrap(api.POST("/notifications/reports"));
      await list.reload();
      show(report.id);
      done(t("sequence.reports.closed"));
    });
  }

  const offline = $derived(blocked("read"));
  const refused = $derived(blocked("control"));
</script>

{#snippet closing()}
  <Button variant="ghost" {...busyWith("close")} disabledReason={refused} onclick={() => void closeNight()}>
    {t("sequence.reports.close")}
  </Button>
{/snippet}

{#if list.error && !(list.data && list.stale)}
  <ErrorState
    title={t("sequence.loadFailed")}
    message={problemText(list.error)}
    retryLabel={t("sequence.retry")}
    busy={list.loading}
    onretry={() => void list.reload()}
  />
{:else if !list.data}
  <Skeleton label={t("sequence.reports.loading")} lines={4} />
{:else if !chosen}
  <EmptyState icon="night" title={t("sequence.reports.empty")} message={t("sequence.reports.emptyHint")} action={closing} />
  {#if refused}<p class="reason">{refused}</p>{/if}
{:else}
  <div class="bar">
    <div class="choice">
      <div class="select">
        <Select
          label={t("sequence.reports.choice")}
          value={chosen.id}
          options={nights.map((night) => ({ value: night.id, label: nameOf(night) }))}
          placeholder={t("sequence.reports.choice")}
          closeLabel={t("sequence.close")}
          {...nights.length > 10 ? { searchLabel: t("sequence.reports.find") } : {}}
          emptyText={t("sequence.reports.findNone")}
          onchange={show}
        />
      </div>
      <IconButton
        icon="chevron-left"
        label={t("sequence.reports.older")}
        disabled={at === nights.length - 1}
        onclick={() => show(nights[at + 1]?.id)}
      />
      <IconButton
        icon="chevron-right"
        label={t("sequence.reports.newer")}
        disabled={at === 0}
        onclick={() => show(nights[at - 1]?.id)}
      />
    </div>
    <div class="actions">
      {#if saves}
        <Button variant="primary" icon="download" {...busyWith("save")} disabledReason={offline} onclick={() => void save(chosen)}>
          {t("sequence.reports.save")}
        </Button>
      {/if}
      {#if !IN_APP}
        <Button {...busyWith("open")} disabledReason={offline} onclick={() => openPage(chosen)}>
          {t("sequence.reports.open")}
        </Button>
      {/if}
      <Button
        {...busyWith("send")}
        disabledReason={refused ?? (list.data.sends ? undefined : t("sequence.reports.sendNeeds"))}
        onclick={() => void send(chosen)}
      >
        {t("sequence.reports.send")}
      </Button>
      <Button {...busyWith("delete")} disabledReason={refused} onclick={() => void remove(chosen)}>
        {t("sequence.reports.delete")}
      </Button>
      {@render closing()}
    </div>
    <p class="muted">{t(saves ? "sequence.reports.saveHint" : "sequence.reports.inApp")}</p>
    {#if refused}
      <p class="reason">{refused}</p>
    {:else if !list.data.sends}
      <p class="reason">{t("sequence.reports.sendNeeds")} <a href="#/system/notifications">{t("sequence.reports.channels")}</a></p>
    {/if}
  </div>
  {#key chosen.id}
    <Report id={chosen.id} {zone} known={nights.map((night) => night.id)} />
  {/key}
{/if}

<style>
  .bar,
  .actions,
  .choice {
    display: flex;
    gap: var(--space-2);
    min-width: 0;
  }

  .bar {
    flex-direction: column;
  }

  .choice {
    align-items: end;
  }

  .actions {
    flex-wrap: wrap;
  }

  .select {
    flex: 1;
    max-width: 40rem;
    min-width: 0;
  }

  p {
    overflow-wrap: anywhere;
  }

  .muted {
    color: var(--color-ink-muted);
  }

  .reason {
    color: var(--color-warning);
  }
</style>
