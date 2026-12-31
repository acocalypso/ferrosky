<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* A table that scrolls inside itself when the screen is narrow. */
  import { t } from "$core/i18n.svelte";
  import { ROWS } from "./reports";

  interface Column {
    head: string;
    number?: boolean;
    /** Long names break instead of pushing the other columns out. */
    wrap?: boolean;
  }
  type Cell = string | { text: string; href: string };
  interface Props {
    /** Name for screen readers. */
    label: string;
    columns: readonly Column[];
    /** The first cell names the row. */
    rows: readonly (readonly Cell[])[];
    total?: readonly string[];
  }
  let { label, columns, rows, total }: Props = $props();

  let room = $state(0);
  let width = $state(0);
  // The keyboard needs to reach what scrolls, and only that.
  const scrolls = $derived(width > room + 1);
</script>

{#snippet line(cells: readonly Cell[])}
  {#each cells as cell, i (i)}
    <svelte:element this={i === 0 ? "th" : "td"} scope={i === 0 ? "row" : undefined} class={{ number: columns[i]?.number, wrap: columns[i]?.wrap }}>
      {#if typeof cell === "string"}{cell}{:else}<a href={cell.href}>{cell.text}</a>{/if}
    </svelte:element>
  {/each}
{/snippet}

<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
<div
  class="scroll"
  bind:clientWidth={room}
  role={scrolls ? "region" : undefined}
  aria-label={scrolls ? label : undefined}
  tabindex={scrolls ? 0 : undefined}
>
  <table bind:offsetWidth={width} aria-label={label}>
    <thead>
      <tr>
        {#each columns as column, i (i)}<th scope="col" class={{ number: column.number }}>{column.head}</th>{/each}
      </tr>
    </thead>
    <tbody>
      {#each rows.slice(0, ROWS) as cells, i (i)}<tr>{@render line(cells)}</tr>{/each}
    </tbody>
    {#if total}<tfoot><tr>{@render line(total)}</tr></tfoot>{/if}
  </table>
</div>
{#if rows.length > ROWS}<p>{t("sequence.reports.more", { count: rows.length - ROWS })}</p>{/if}

<style>
  .scroll {
    min-width: 0;
    overflow-x: auto;
  }

  table {
    min-width: 100%;
    border-collapse: collapse;
    font-variant-numeric: tabular-nums;
  }

  th,
  td {
    padding: var(--space-2) var(--space-4) var(--space-2) 0;
    text-align: left;
    white-space: nowrap;
    font-weight: inherit;
  }

  th:last-child,
  td:last-child {
    padding-right: 0;
  }

  .wrap {
    min-width: 10rem;
    white-space: normal;
    overflow-wrap: anywhere;
  }

  .number {
    text-align: right;
  }

  thead th {
    color: var(--color-ink-muted);
    font-size: var(--text-caption);
  }

  tbody tr,
  tfoot tr {
    border-top: var(--stroke-line) solid var(--color-line-subtle);
  }

  tfoot tr > :global(*) {
    font-weight: var(--weight-strong);
  }

  a {
    display: inline-flex;
    align-items: center;
    min-height: var(--hit-min);
    margin-block: calc(-1 * var(--space-2));
  }

  p {
    color: var(--color-ink-muted);
  }
</style>
