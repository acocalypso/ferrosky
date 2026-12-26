<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts" generics="T">
  import type { Snippet } from "svelte";

  interface Props {
    /** Accessible name of the list. */
    label: string;
    items: ReadonlyArray<T>;
    key: (item: T) => string | number;
    row: Snippet<[T]>;
    /** Buttons beside a row, always visible. */
    actions?: Snippet<[T]>;
    /** Makes rows buttons. */
    onselect?: (item: T) => void;
    selected?: string | number | null;
    empty?: Snippet;
  }
  let { label, items, key, row, actions, onselect, selected = null, empty }: Props = $props();
</script>

{#if items.length === 0}
  {@render empty?.()}
{:else}
  <ul aria-label={label}>
    {#each items as item (key(item))}
      <li class={[selected === key(item) && "selected"]}>
        {#if onselect}
          <button
            type="button"
            class="main"
            aria-current={selected === key(item) ? "true" : undefined}
            onclick={() => onselect(item)}>{@render row(item)}</button
          >
        {:else}
          <div class="main">{@render row(item)}</div>
        {/if}
        {#if actions}<div class="actions">{@render actions(item)}</div>{/if}
      </li>
    {/each}
  </ul>
{/if}

<style>
  ul {
    display: flex;
    flex-direction: column;
    list-style: none;
  }

  li {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-inline);
    border-bottom: var(--stroke-line) solid var(--color-line-subtle);
    border-left: 4px solid transparent;
  }

  .selected {
    border-left-color: var(--color-accent);
    background: var(--color-selection);
    color: var(--color-on-selection);
  }

  .main {
    flex: 1 1 12rem;
    min-width: 0;
    min-height: var(--control-height);
    padding: var(--space-2);
    border: 0;
    background: transparent;
    text-align: left;
    overflow-wrap: anywhere;
  }

  button.main {
    cursor: pointer;
  }

  button.main:focus-visible {
    outline-offset: calc(-1 * var(--stroke-focus));
  }

  @media (hover: hover) {
    li:not(.selected):has(button.main:hover) {
      background: var(--color-hover);
    }
  }

  .actions {
    display: flex;
    gap: var(--space-inline);
    margin-left: auto;
    padding: var(--space-1) var(--space-2);
  }
</style>
