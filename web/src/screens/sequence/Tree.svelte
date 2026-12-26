<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /*
   * The sequence as an indented list. Rows outside the view are not laid out
   * (`content-visibility`), which keeps a night of several hundred items smooth on a phone.
   */
  import { tick, untrack } from "svelte";
  import { SvelteSet } from "svelte/reactivity";
  import { t } from "$core/i18n.svelte";
  import { Button, Icon, IconButton, type IconName } from "$ui";
  import type { Live } from "./live.svelte";
  import { ancestors, repetition, running, visible, type Item } from "./model";
  import { kindName, summary } from "./names";

  interface Props {
    live: Live;
    /** An item to show, e.g. the one a refusal names. */
    focus: string | null;
    onopen: (id: string) => void;
  }
  let { live, focus, onopen }: Props = $props();

  const collapsed = new SvelteSet<string>();
  let follow = $state(true);
  let list: HTMLElement | undefined = $state();

  const tree = $derived(live.definition.data?.tree);
  const rows = $derived(tree ? visible(tree, collapsed) : []);
  const current = $derived(live.running && tree ? (running(tree, live.nodes)[0]?.id ?? null) : null);

  async function reveal(id: string): Promise<void> {
    const item = untrack(() => tree?.byId.get(id));
    if (!item) return;
    // Not a dependency of the effect: the user may collapse the block again.
    untrack(() => ancestors(item).forEach((up) => collapsed.delete(up.id)));
    await tick();
    // After the shell has moved focus to the heading of a new view, which scrolls to the top.
    await new Promise(requestAnimationFrame);
    list?.querySelector(`[data-id="${CSS.escape(id)}"]`)?.scrollIntoView({ block: "center" });
  }

  $effect(() => {
    const id = focus;
    if (!id) return;
    follow = false;
    void reveal(id);
  });

  $effect(() => {
    if (current && follow) void reveal(current);
  });

  function toggle(item: Item): void {
    follow = false;
    if (!collapsed.delete(item.id)) collapsed.add(item.id);
  }

  interface Mark {
    icon: IconName;
    text: string;
  }

  function mark(item: Item): Mark | null {
    if (item.node.enabled === false) return { icon: "minus", text: t("sequence.node.disabled") };
    const state = live.nodes.get(item.id);
    if (!state) return null;
    const step = repetition(state.detail);
    const icons = { running: "play", finished: "check", failed: "alert", skipped: "chevron-right", disabled: "minus" } as const;
    return {
      icon: icons[state.status],
      text:
        state.status === "running" && step
          ? t("sequence.of", { n: step.index, m: step.total })
          : t(`sequence.node.${state.status}`),
    };
  }

  const userScrolls = () => (follow = false);
</script>

<div class="tree">
  <div class="tools">
    <Button
      variant="ghost"
      onclick={() => {
        for (const item of tree?.order ?? []) if (item.depth > 0 && item.children.length) collapsed.add(item.id);
        follow = false;
      }}>{t("sequence.collapseAll")}</Button
    >
    <Button variant="ghost" onclick={() => collapsed.clear()}>{t("sequence.expandAll")}</Button>
    {#if current && !follow}
      <Button icon="target" onclick={() => (follow = true)}>{t("sequence.toCurrent")}</Button>
    {/if}
  </div>
  <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
  <ul
    bind:this={list}
    aria-label={t("sequence.tab.tree")}
    onwheel={userScrolls}
    ontouchmove={userScrolls}
  >
    {#each rows as item (item.id)}
      {const state = $derived(live.nodes.get(item.id))}
      {const status = $derived(mark(item))}
      {const label = $derived(kindName(item.kind, live.displayNames))}
      <li
        data-id={item.id}
        style:--depth={Math.min(item.depth, 6)}
        class={[
          live.running && state?.status === "running" && "running",
          item.id === current && "current",
          !item.active && "off",
          (state?.status === "failed" || live.issue?.id === item.id) && "bad",
        ]}
      >
        {#if item.children.length > 0}
          <IconButton
            variant="ghost"
            icon={collapsed.has(item.id) ? "chevron-right" : "chevron-down"}
            label={t(collapsed.has(item.id) ? "sequence.expand" : "sequence.collapse", { name: label })}
            onclick={() => toggle(item)}
          />
        {:else}
          <span class="gap"></span>
        {/if}
        <button type="button" class="row" aria-current={item.id === current ? "step" : undefined} onclick={() => onopen(item.id)}>
          <span class="title">
            {#if item.list !== "items"}<span class="role">{t(`sequence.role.${item.list}`)}</span>{/if}
            <span class="name">{label}</span>
          </span>
          {#if summary(item.node)}<span class="muted">{summary(item.node)}</span>{/if}
          {#if status}
            <span class="status"><Icon name={status.icon} size={16} />{status.text}</span>
          {/if}
          {#if live.issue?.id === item.id}
            <span class="error">{live.issue.reason}</span>
          {:else if state?.error}
            <span class="error">{state.error}</span>
          {:else if state?.status === "running" && state.detail && !repetition(state.detail)}
            <span>{state.detail}</span>
          {/if}
          {#if item.active && live.unavailable.has(item.kind)}
            <span class="error">{t("sequence.cannotRun")}</span>
          {/if}
        </button>
      </li>
    {/each}
  </ul>
</div>

<style>
  .tree {
    display: flex;
    flex-direction: column;
    gap: var(--space-2);
    min-width: 0;
  }

  .tools {
    padding-inline: var(--space-1);
    background: var(--color-surface);
    border-radius: var(--radius-control);
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-2);
  }

  ul {
    list-style: none;
    min-width: 0;
  }

  li {
    display: flex;
    align-items: stretch;
    min-width: 0;
    padding-inline-start: calc(var(--depth) * 0.75rem);
    border-bottom: var(--stroke-line) solid var(--color-line-subtle);
    content-visibility: auto;
    contain-intrinsic-block-size: auto 3.5rem;
    scroll-margin-block: 5rem;
  }

  li > :global(:first-child) {
    flex: none;
    align-self: center;
  }

  .gap {
    width: var(--hit-min);
    position: relative;
  }

  .gap::before {
    content: "";
    position: absolute;
    inset-inline-start: 50%;
    bottom: 0;
    height: var(--space-3);
    width: var(--space-3);
    border-inline-start: var(--stroke-line) solid var(--color-line);
    border-bottom: var(--stroke-line) solid var(--color-line);
    border-end-start-radius: var(--space-1);
  }

  li:hover:not(.running) {
    background: var(--color-hover);
  }

  .row {
    flex: 1;
    display: flex;
    flex-direction: column;
    justify-content: center;
    align-items: flex-start;
    gap: var(--space-1);
    min-width: 0;
    min-height: var(--hit-min);
    padding: var(--space-2);
    border: 0;
    background: none;
    color: var(--color-ink);
    font: inherit;
    text-align: start;
    overflow-wrap: anywhere;
    cursor: pointer;
  }

  .title {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-2);
  }

  .name {
    font-weight: var(--weight-strong);
  }

  .role {
    border: var(--stroke-line) solid var(--color-line);
    border-radius: var(--radius-control);
    padding: 0 var(--space-1);
    font-size: var(--text-caption);
  }

  .muted,
  .off .name {
    color: var(--color-ink-muted);
  }

  .off .name {
    font-weight: var(--weight-body);
  }

  .status {
    display: inline-flex;
    align-items: center;
    gap: var(--space-1);
    font-size: var(--text-caption);
  }

  .running {
    background: var(--color-surface);
  }

  .running:not(.current) .status {
    color: var(--color-accent);
  }

  .current {
    background: var(--color-selection);
    color: var(--color-on-selection);
    box-shadow: inset var(--stroke-focus) 0 0 var(--color-accent);
  }

  .current .row,
  .current .muted {
    color: var(--color-on-selection);
  }

  .bad {
    box-shadow: inset var(--stroke-focus) 0 0 var(--color-danger);
  }

  .error {
    color: var(--color-danger);
    font-weight: var(--weight-strong);
  }

  .current .error {
    color: var(--color-on-selection);
  }

  @media (min-width: 1000px) {
    ul {
      max-height: calc(100dvh - 15rem);
      overflow-y: auto;
    }
  }
</style>
