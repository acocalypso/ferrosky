<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /*
   * A list in a dialog instead of a native select: the browser draws a native list in its own
   * colours, which would be a white flash at night.
   */
  import Dialog from "./Dialog.svelte";
  import Field from "./Field.svelte";
  import Icon from "./Icon.svelte";
  import { uid } from "./id";
  import { moveIndex } from "./roving";
  import type { SelectOption } from "./types";

  interface Props {
    label: string;
    options: ReadonlyArray<SelectOption>;
    value?: string;
    /** Shown while nothing is chosen. */
    placeholder: string;
    closeLabel: string;
    /** Adds a filter field above the list. */
    searchLabel?: string;
    /** Shown when the list, or the filtered list, has no entry. */
    emptyText: string;
    help?: string;
    error?: string;
    disabled?: boolean;
    disabledReason?: string;
    onchange?: (value: string) => void;
  }
  let {
    label,
    options,
    value = $bindable(""),
    placeholder,
    closeLabel,
    searchLabel,
    emptyText,
    help,
    error,
    disabled = false,
    disabledReason,
    onchange,
  }: Props = $props();

  const listId = uid("list");
  let open = $state(false);
  let filter = $state("");
  let list: HTMLElement | undefined = $state();

  const selected = $derived(options.find((option) => option.value === value));
  const shown = $derived(
    options.filter((option) => option.label.toLocaleLowerCase().includes(filter.toLocaleLowerCase())),
  );
  const tabStop = $derived.by(() => {
    const index = shown.findIndex((option) => option.value === value && !option.disabled);
    return index >= 0 ? index : shown.findIndex((option) => !option.disabled);
  });

  const items = () => Array.from(list?.querySelectorAll<HTMLElement>('[role="option"]') ?? []);

  function show() {
    if (disabled || disabledReason) return;
    filter = "";
    open = true;
  }

  function choose(option: SelectOption) {
    if (option.disabled) return;
    open = false;
    if (option.value === value) return;
    value = option.value;
    onchange?.(value);
  }

  function keydown(event: KeyboardEvent, index: number) {
    const next = moveIndex(
      event.key,
      index,
      shown.map((option) => !option.disabled),
    );
    if (next === null) return;
    event.preventDefault();
    items()[next]?.focus();
  }
</script>

<Field {label} {help} {error} {disabledReason} group>
  {#snippet control({ id, labelId, describedby, invalid })}
    <button
      {id}
      type="button"
      class="fs-input trigger"
      aria-haspopup="listbox"
      aria-expanded={open}
      aria-labelledby="{labelId} {id}-value"
      aria-describedby={describedby}
      data-invalid={invalid ? "true" : undefined}
      aria-disabled={disabled || disabledReason ? "true" : undefined}
      onclick={show}
      onkeydown={(event) => {
        if (event.key === "ArrowDown") {
          event.preventDefault();
          show();
        }
      }}
    >
      <span id="{id}-value" class={[!selected && "placeholder"]}>{selected?.label ?? placeholder}</span>
      <Icon name="chevron-down" />
    </button>
  {/snippet}
</Field>

<Dialog bind:open title={label} {closeLabel}>
  {#if searchLabel}
    <input
      class="fs-input"
      type="search"
      data-autofocus
      autocomplete="off"
      spellcheck="false"
      aria-label={searchLabel}
      placeholder={searchLabel}
      aria-controls={listId}
      bind:value={filter}
      onkeydown={(event) => {
        if (event.key === "ArrowDown") {
          event.preventDefault();
          items()[Math.max(0, tabStop)]?.focus();
        }
      }}
    />
  {/if}
  <div bind:this={list} id={listId} role="listbox" aria-label={label}>
    {#each shown as option, index (option.value)}
      <button
        type="button"
        role="option"
        aria-selected={option.value === value}
        data-autofocus={!searchLabel && index === tabStop ? true : undefined}
        aria-disabled={option.disabled ? "true" : undefined}
        tabindex={index === tabStop ? 0 : -1}
        onclick={() => choose(option)}
        onkeydown={(event) => keydown(event, index)}
      >
        <span class="mark">{#if option.value === value}<Icon name="check" size={20} />{/if}</span>
        <span>{option.label}</span>
      </button>
    {/each}
  </div>
  {#if shown.length === 0}<p role="status">{emptyText}</p>{/if}
</Dialog>

<style>
  .trigger {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-inline);
    cursor: pointer;
  }

  .trigger span {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .placeholder {
    color: var(--color-ink-muted);
  }

  [role="listbox"] {
    display: flex;
    flex-direction: column;
  }

  [role="option"] {
    display: flex;
    flex: none;
    align-items: center;
    gap: var(--space-inline);
    min-height: var(--control-height);
    padding: var(--space-2);
    border: 0;
    border-bottom: var(--stroke-line) solid var(--color-line-subtle);
    background: transparent;
    text-align: left;
    cursor: pointer;
  }

  [role="option"]:focus-visible {
    outline-offset: calc(-1 * var(--stroke-focus));
  }

  @media (hover: hover) {
    [role="option"]:hover:not([aria-disabled="true"]) {
      background: var(--color-hover);
    }
  }

  [aria-selected="true"] {
    background: var(--color-selection);
    color: var(--color-on-selection);
    font-weight: var(--weight-strong);
  }

  [role="option"][aria-disabled="true"] {
    color: var(--color-disabled-ink);
    cursor: not-allowed;
  }

  .mark {
    flex: none;
    width: 20px;
    display: inline-flex;
  }
</style>
