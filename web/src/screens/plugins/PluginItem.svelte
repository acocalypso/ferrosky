<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* One item of a panel. Everything a plugin sends is shown as text, never as markup. */
  import { formatNumber } from "$core/format";
  import { problemText, t } from "$core/i18n.svelte";
  import { chartData, MAX_ROWS, pointer, short, type Item } from "$core/panels";
  import type { ItemState, PanelView } from "$core/plugins.svelte";
  import { Button, confirm, LineChart, Stat } from "$ui";
  import { blocked } from "../system/common";
  import PluginForm from "./PluginForm.svelte";

  interface Props {
    view: PanelView;
    item: Item;
    index: number;
    state: ItemState;
    level: 3 | 4;
  }
  let { view, item, index, state: kept, level }: Props = $props();

  const reason = $derived(blocked("control"));

  function textOf(value: unknown, decimals?: number): string {
    if (value === null || value === undefined) return "-";
    if (typeof value === "boolean") return t(value ? "plugins.yes" : "plugins.no");
    if (typeof value === "string") return short(value);
    if (typeof value === "number") {
      const separator = formatNumber(1.5, 1).charAt(1);
      if (decimals !== undefined) return value.toFixed(decimals).replace(".", separator);
      return String(value).replace(".", separator);
    }
    return short(JSON.stringify(value));
  }

  const reading = $derived(item.type === "value" || item.type === "table" ? view.value(index, item.source) : undefined);
  const rows = $derived(reading?.ok && Array.isArray(reading.value) ? (reading.value as unknown[]) : []);
  const chart = $derived(item.type === "chart" ? chartData(kept.lines) : null);
  const summary = $derived.by(() => {
    if (item.type !== "chart") return "";
    const latest = item.series.map((s, i) => `${s.label}: ${textOf(kept.lines[i]?.at(-1)?.[1])}`);
    return `${item.title} ${item.unit ?? ""}. ${latest.join(", ")}`;
  });

  const lineErrors = $derived(
    item.type !== "chart"
      ? []
      : item.series.flatMap((s) => {
          const answer = "route" in s.source ? view.routes.get(s.source.route)?.value : undefined;
          return answer && !answer.ok ? [`${s.label}: ${short(problemText(answer.error))}`] : [];
        }),
  );

  let url = $state<string>();
  $effect(() => {
    const picture = kept.picture;
    if (!picture?.ok) return;
    const next = URL.createObjectURL(picture.value);
    url = next;
    return () => {
      url = undefined;
      URL.revokeObjectURL(next);
    };
  });

  async function press() {
    if (item.type !== "button") return;
    const { label, route, method, body, confirm: question } = item;
    if (
      question !== undefined &&
      !(await confirm({
        title: label,
        message: `${question} (${t("plugins.panelOf", { plugin: view.name })})`,
        confirmLabel: label,
        cancelLabel: t("plugins.cancel"),
        closeLabel: t("plugins.cancel"),
        danger: true,
      }))
    )
      return;
    // The plugin may have changed or the right may be gone while the question was open.
    if (!blocked("control")) await view.call(index, method, route, body);
  }
</script>

{#snippet heading(title: string)}
  <svelte:element this={`h${level}`}>{title}</svelte:element>
{/snippet}

{#snippet answer()}
  <div role="status">
    {#if kept.pending}
      <p class="muted">{t("plugins.working")}</p>
    {:else if kept.answer?.ok}
      <p class="done">{t("plugins.done")}</p>
    {:else if kept.answer}
      <p class="problem">{short(problemText(kept.answer.error))}</p>
    {/if}
  </div>
{/snippet}

<div class={["item", item.type]}>
  {#if item.type === "text"}
    <p class="text">{item.text}</p>
  {:else if item.type === "value"}
    <Stat
      label={item.label}
      value={reading?.ok ? textOf(reading.value, item.decimals) : null}
      {...item.unit === undefined ? {} : { unit: item.unit }}
      {...reading && !reading.ok ? { tone: "warning" as const, hint: short(problemText(reading.error)) } : {}}
    />
  {:else if item.type === "chart" && chart}
    {@render heading(item.unit ? `${item.title} (${item.unit})` : item.title)}
    {#each lineErrors as line, i (i)}
      <p class="problem">{line}</p>
    {/each}
    <LineChart
      {summary}
      x={chart.x}
      series={item.series.map((s, i) => ({ label: s.label, values: chart.values[i] ?? [] }))}
      height={200}
      spanGaps
      formatX={(x) => formatNumber(x)}
      formatY={(y) => formatNumber(y)}
      emptyText={t("plugins.noValues")}
    />
  {:else if item.type === "table"}
    {#if item.title !== undefined}{@render heading(item.title)}{/if}
    {#if reading && !reading.ok}
      <p class="problem">{short(problemText(reading.error))}</p>
    {:else if rows.length === 0}
      <p class="muted">{t("plugins.noValues")}</p>
    {:else}
      <div class="scroll">
        <table>
          <thead>
            <tr>
              {#each item.columns as column, i (i)}<th scope="col">{column.title}</th>{/each}
            </tr>
          </thead>
          <tbody>
            {#each rows.slice(0, MAX_ROWS) as row, r (r)}
              <tr>
                {#each item.columns as column, i (i)}
                  <td class="tabular">{textOf(pointer(row, column.pointer))}</td>
                {/each}
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
      {#if rows.length > MAX_ROWS}
        <p class="muted">{t("plugins.moreRows", { shown: MAX_ROWS, all: rows.length })}</p>
      {/if}
    {/if}
  {:else if item.type === "image"}
    {#if kept.picture && !kept.picture.ok}
      <p class="problem">{item.label}: {short(problemText(kept.picture.error))}</p>
    {:else if url}
      <figure>
        <img src={url} alt={item.label} />
        <figcaption class="muted" aria-hidden="true">{item.label}</figcaption>
      </figure>
    {:else}
      <p class="muted">{t("plugins.pictureLoading", { picture: item.label })}</p>
    {/if}
  {:else if item.type === "button"}
    <Button busy={kept.pending} disabledReason={reason} onclick={() => void press()}>{item.label}</Button>
    {@render answer()}
  {:else if item.type === "form"}
    {#if item.title !== undefined}{@render heading(item.title)}{/if}
    <PluginForm
      schema={item.schema}
      state={kept}
      submit={item.submit}
      {reason}
      onsubmit={(body) => void view.call(index, item.method, item.route, body)}
    />
    {@render answer()}
  {:else if item.type === "unknown"}
    <p class="muted">{t("plugins.unknownItem", { plugin: view.name, kind: short(item.kind) })}</p>
  {/if}
</div>

<style>
  .item {
    display: flex;
    flex-direction: column;
    align-items: stretch;
    gap: var(--space-2);
    min-width: 0;
    overflow-wrap: anywhere;
  }

  .item.button {
    align-items: flex-start;
  }

  h3,
  h4 {
    font-size: var(--text-label);
  }

  .text {
    white-space: pre-wrap;
  }

  .muted {
    color: var(--color-ink-muted);
  }

  .done {
    color: var(--color-success);
  }

  .problem {
    color: var(--color-danger);
  }

  figure {
    min-width: 0;
  }

  img {
    display: block;
    max-width: 100%;
    max-height: 20rem;
    margin-inline: auto;
    object-fit: contain;
  }

  figcaption {
    font-size: var(--text-caption);
  }

  .scroll {
    overflow-x: auto;
  }

  /* A short heading such as "Flux" is never broken inside the word. */
  th {
    overflow-wrap: break-word;
  }

  table {
    width: 100%;
    border-collapse: collapse;
    font-size: var(--text-caption);
  }

  th,
  td {
    padding: var(--space-1) var(--space-2) var(--space-1) 0;
    border-bottom: var(--stroke-line) solid var(--color-line-subtle);
    text-align: left;
    vertical-align: top;
  }
</style>
