<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import type { Snippet } from "svelte";
  import Icon from "./Icon.svelte";
  import { uid } from "./id";
  import { moveIndex } from "./roving";
  import type { TabItem } from "./types";

  interface Props {
    /** Accessible name of the tab list. */
    label: string;
    tabs: ReadonlyArray<TabItem>;
    selected?: string;
    onchange?: (id: string) => void;
    /** The panel of the selected tab. */
    children: Snippet<[string]>;
  }
  let { label, tabs, selected = $bindable(""), onchange, children }: Props = $props();

  const id = uid("tabs");
  const buttons: HTMLButtonElement[] = [];
  const current = $derived(
    tabs.find((tab) => tab.id === selected && !tab.disabled) ?? tabs.find((tab) => !tab.disabled),
  );

  function choose(tab: TabItem) {
    if (tab.disabled || tab.id === current?.id) return;
    selected = tab.id;
    onchange?.(tab.id);
  }

  function keydown(event: KeyboardEvent, index: number) {
    if (event.key === "ArrowUp" || event.key === "ArrowDown") return;
    const next = moveIndex(
      event.key,
      index,
      tabs.map((tab) => !tab.disabled),
    );
    if (next === null) return;
    event.preventDefault();
    buttons[next]?.focus();
    buttons[next]?.scrollIntoView?.({ block: "nearest", inline: "nearest" });
    const tab = tabs[next];
    if (tab) choose(tab);
  }
</script>

<div class="tabs">
  <div role="tablist" aria-label={label}>
    {#each tabs as tab, index (tab.id)}
      <button
        bind:this={buttons[index]}
        id="{id}-tab-{tab.id}"
        type="button"
        role="tab"
        aria-selected={tab.id === current?.id}
        aria-controls="{id}-panel"
        aria-disabled={tab.disabled ? "true" : undefined}
        tabindex={tab.id === current?.id ? 0 : -1}
        onclick={() => choose(tab)}
        onkeydown={(event) => keydown(event, index)}
      >
        {#if tab.icon}<Icon name={tab.icon} />{/if}
        <span>{tab.label}</span>
      </button>
    {/each}
  </div>
  <div id="{id}-panel" role="tabpanel" aria-labelledby="{id}-tab-{current?.id}" tabindex="0">
    {#if current}{@render children(current.id)}{/if}
  </div>
</div>

<style>
  .tabs {
    display: flex;
    flex-direction: column;
    gap: var(--space-section);
    min-width: 0;
  }

  [role="tablist"] {
    display: flex;
    overflow-x: auto;
    padding: 4px;
    border-bottom: var(--stroke-line) solid var(--color-line-subtle);
  }

  button {
    display: inline-flex;
    flex: none;
    align-items: center;
    gap: var(--space-inline);
    min-height: var(--control-height);
    min-width: var(--hit-min);
    padding: var(--space-1) var(--space-3);
    border: 0;
    border-bottom: 4px solid transparent;
    background: transparent;
    cursor: pointer;
    white-space: nowrap;
  }

  [aria-selected="true"] {
    border-bottom-color: var(--color-accent);
    font-weight: var(--weight-strong);
  }

  [aria-disabled="true"] {
    color: var(--color-disabled-ink);
    cursor: not-allowed;
  }

  @media (forced-colors: active) {
    [aria-selected="true"] {
      border-bottom-color: Highlight;
    }
  }
</style>
