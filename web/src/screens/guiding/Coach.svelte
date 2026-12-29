<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* Read-only recommendations of the guiding coach (internal guider only). */
  import { api, unwrap, type Schemas } from "$core/api";
  import { formatDateTime } from "$core/format";
  import { problemText, t } from "$core/i18n.svelte";
  import { resource } from "$core/resource.svelte";
  import { Badge, Card, Skeleton, type Tone } from "$ui";
  import { findingText } from "./texts";

  type Finding = Schemas["CoachFindingDto"];

  const status = resource<Schemas["CoachStatusDto"]>(
    (signal) => unwrap(api.GET("/guider/coach", { signal })),
    { topics: ["guider.coach"], reduce: (_, e) => e.data as unknown as Schemas["CoachStatusDto"] },
  );
  const hints = resource((signal) => unwrap(api.GET("/guider/coach/hints", { signal })), {
    topics: ["guider.hint"],
  });
  const history = resource(
    (signal) => unwrap(api.GET("/guider/coach/history", { params: { query: { max: 1 } }, signal })),
    { topics: ["job.finished"] },
  );

  const RANK: Record<string, number> = { problem: 0, warning: 1, info: 2, good: 3 };
  const TONE: Record<string, Tone> = { problem: "danger", warning: "warning", info: "info", good: "success" };

  const running = $derived(status.data?.phase === "Running");
  const report = $derived(history.data?.[0]);
  const findings = $derived(
    [
      ...(hints.data ?? []),
      ...(running ? (status.data?.findings ?? []) : (status.data?.report?.findings ?? report?.findings ?? [])),
    ].sort((a, b) => (RANK[a.severity] ?? 4) - (RANK[b.severity] ?? 4)),
  );
</script>

{#snippet finding(item: Finding)}
  {const message = $derived(findingText(item))}
  <li>
    <Badge label={t(`guiding.coach.severity.${item.severity}`)} tone={TONE[item.severity] ?? "neutral"} />
    <p lang={message.english ? "en" : undefined}>{message.text}</p>
  </li>
{/snippet}

<Card title={t("guiding.coach.title")}>
  {#if status.data}
    {#if running}
      <p>{t("guiding.coach.running", { percent: Math.round(status.data.progress * 100) })}</p>
    {:else if report}
      <p class="muted">{t("guiding.coach.from", { time: formatDateTime(report.timestamp) })}</p>
    {/if}
    {#if history.error ?? hints.error}
      <p class="muted" role="status">{t("guiding.coach.unread")} {problemText(history.error ?? hints.error)}</p>
    {/if}
    {#if findings.length === 0}
      {#if !history.error && !hints.error}<p class="muted">{t("guiding.coach.none")}</p>{/if}
    {:else}
      <ul>{@render finding(findings[0] as Finding)}</ul>
      {#if findings.length > 1}
        <details>
          <summary>{t("guiding.coach.more", { count: findings.length - 1 })}</summary>
          <ul>
            {#each findings.slice(1) as item (item.id)}{@render finding(item)}{/each}
          </ul>
        </details>
      {/if}
    {/if}
  {:else if status.error}
    <p class="muted">{t("guiding.coach.unavailable")}</p>
  {:else}
    <Skeleton label={t("guiding.loading")} lines={2} />
  {/if}
</Card>

<style>
  ul {
    display: flex;
    flex-direction: column;
    gap: var(--space-stack);
    list-style: none;
  }

  p {
    overflow-wrap: anywhere;
  }

  .muted {
    color: var(--color-ink-muted);
  }
</style>
