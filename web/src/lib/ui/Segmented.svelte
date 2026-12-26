<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import Field from "./Field.svelte";
  import Icon from "./Icon.svelte";
  import { moveIndex } from "./roving";
  import type { SegmentOption } from "./types";

  interface Props {
    label: string;
    hideLabel?: boolean;
    options: ReadonlyArray<SegmentOption>;
    value?: string;
    help?: string;
    error?: string;
    disabled?: boolean;
    disabledReason?: string;
    onchange?: (value: string) => void;
  }
  let {
    label,
    hideLabel = false,
    options,
    value = $bindable(""),
    help,
    error,
    disabled = false,
    disabledReason,
    onchange,
  }: Props = $props();

  const blocked = $derived(disabled || Boolean(disabledReason));
  const buttons: HTMLButtonElement[] = [];
  const tabStop = $derived.by(() => {
    const selected = options.findIndex((option) => option.value === value && !option.disabled);
    return selected >= 0 ? selected : options.findIndex((option) => !option.disabled);
  });

  function choose(option: SegmentOption) {
    if (blocked || option.disabled || option.value === value) return;
    value = option.value;
    onchange?.(value);
  }

  function keydown(event: KeyboardEvent, index: number) {
    const next = moveIndex(
      event.key,
      index,
      options.map((option) => !option.disabled),
    );
    if (next === null) return;
    event.preventDefault();
    buttons[next]?.focus();
    const option = options[next];
    if (option) choose(option);
  }
</script>

<Field {label} {hideLabel} {help} {error} {disabledReason} group>
  {#snippet control({ labelId, describedby })}
    <div role="radiogroup" aria-labelledby={labelId} aria-describedby={describedby}>
      {#each options as option, index (option.value)}
        <button
          bind:this={buttons[index]}
          type="button"
          role="radio"
          aria-checked={option.value === value}
          aria-disabled={blocked || option.disabled ? "true" : undefined}
          tabindex={index === tabStop ? 0 : -1}
          onclick={() => choose(option)}
          onkeydown={(event) => keydown(event, index)}
        >
          {#if option.icon}<Icon name={option.icon} />{/if}
          <span>{option.label}</span>
        </button>
      {/each}
    </div>
  {/snippet}
</Field>

<style>
  [role="radiogroup"] {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-1);
  }

  button {
    display: inline-flex;
    flex: 1 1 auto;
    align-items: center;
    justify-content: center;
    gap: var(--space-inline);
    min-height: var(--control-height);
    min-width: var(--hit-min);
    padding: var(--space-1) var(--space-3);
    border: var(--stroke-line) solid var(--color-line);
    border-radius: var(--radius-control);
    background: var(--color-surface);
    cursor: pointer;
    overflow-wrap: anywhere;
    touch-action: manipulation;
  }

  [aria-checked="true"] {
    border-color: var(--color-accent);
    box-shadow: inset 0 -2px var(--color-accent);
    background: var(--color-selection);
    color: var(--color-on-selection);
    font-weight: var(--weight-strong);
  }

  [aria-disabled="true"] {
    border-style: dashed;
    border-color: var(--color-disabled-line);
    color: var(--color-disabled-ink);
    cursor: not-allowed;
  }

  @media (forced-colors: active) {
    [aria-checked="true"] {
      border-color: Highlight;
    }
  }
</style>
