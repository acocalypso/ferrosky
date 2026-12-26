<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* Alerts, faults and failures from the event journal, newest first. */
  import { ApiProblem, api, unwrap } from "$core/api";
  import { formatDateTime } from "$core/format";
  import { problemText, t } from "$core/i18n.svelte";
  import { resource } from "$core/resource.svelte";
  import { Badge, Button, EmptyState } from "$ui";
  import { deviceName, jobName } from "./common";
  import Load from "./Load.svelte";
  import { EVENT_TOPICS, history, type Entry, type EventFrame } from "./logic";

  const PAGE = 1000;

  /** Everything of these topics the daemon's journal still holds. */
  async function load(signal: AbortSignal): Promise<EventFrame[]> {
    const read = (after: number) =>
      unwrap(
        api.GET("/events", {
          params: { query: { after, limit: PAGE, topics: EVENT_TOPICS.join(",") } },
          signal,
        }),
      );
    let answer = await read(0);
    // Older than the journal: start a little inside it.
    if (answer.gap) answer = await read(Math.max(0, answer.lastSeq - 9000));
    const events = [...answer.events];
    for (let page = 1; page < 12 && answer.events.length === PAGE; page += 1) {
      answer = await read(answer.lastSeq);
      events.push(...answer.events);
    }
    return events;
  }

  const events = resource(load, {
    topics: EVENT_TOPICS,
    reduce: (data, event) =>
      data.some((e) => e.seq === event.seq) ? data : [...data, event as unknown as EventFrame],
  });
  const entries = $derived(history(events.data ?? []));
  let shown = $state(30);

  function title(entry: Entry): string {
    const subject =
      entry.kind === "jobFailed" ? jobName(entry.subject)
      : entry.kind === "fault" || entry.kind === "lost" ? deviceName(entry.subject)
      : entry.subject;
    return t(`system.event.${entry.kind}`, { subject });
  }

  function detail(entry: Entry): string {
    if (entry.text) return entry.text;
    if (!entry.problem) return "";
    const problem = entry.problem as { status?: number };
    return problemText(ApiProblem.from(problem.status ?? 500, entry.problem));
  }
</script>

<p class="muted">{t("system.event.hint")}</p>
<Load res={events}>
  {#snippet children()}
    {#if entries.length === 0}
      <EmptyState icon="check" title={t("system.event.none")} message={t("system.event.noneHint")} />
    {:else}
      <ul>
        {#each entries.slice(0, shown) as entry (entry.seq)}
          <li>
            <div class="head">
              <Badge label={t(entry.tone === "danger" ? "system.event.error" : "system.event.warning")} tone={entry.tone} />
              <span class="muted tabular">{formatDateTime(entry.at)}</span>
            </div>
            <strong>{title(entry)}</strong>
            {#if detail(entry)}<p>{detail(entry)}</p>{/if}
          </li>
        {/each}
      </ul>
      {#if entries.length > shown}
        <Button onclick={() => (shown += 30)}>{t("system.more")}</Button>
      {/if}
    {/if}
  {/snippet}
</Load>

<style>
  ul {
    list-style: none;
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(min(100%, 22rem), 1fr));
    gap: var(--space-2);
  }

  li {
    display: flex;
    flex-direction: column;
    gap: var(--space-1);
    min-width: 0;
    padding: var(--space-3);
    border: var(--stroke-line) solid var(--color-line-subtle);
    border-radius: var(--radius-card);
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
</style>
