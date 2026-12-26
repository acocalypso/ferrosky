<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import Field from "./Field.svelte";

  interface Props {
    label: string;
    checked?: boolean;
    /** Text for the two states, shown beside the switch. */
    onLabel?: string;
    offLabel?: string;
    help?: string;
    error?: string;
    busy?: boolean;
    disabled?: boolean;
    disabledReason?: string;
    onchange?: (checked: boolean) => void;
  }
  let {
    label,
    checked = $bindable(false),
    onLabel,
    offLabel,
    help,
    error,
    busy = false,
    disabled = false,
    disabledReason,
    onchange,
  }: Props = $props();
</script>

<Field {label} {help} {error} {disabledReason} group>
  {#snippet control({ id, labelId, describedby, invalid })}
    <button
      {id}
      type="button"
      role="switch"
      aria-checked={checked}
      aria-labelledby={labelId}
      aria-describedby={describedby}
      aria-invalid={invalid ? "true" : undefined}
      aria-busy={busy ? "true" : undefined}
      aria-disabled={disabled || disabledReason || busy ? "true" : undefined}
      onclick={() => {
        if (disabled || disabledReason || busy) return;
        checked = !checked;
        onchange?.(checked);
      }}
    >
      <span class="track" aria-hidden="true"><span class="knob"></span></span>
      {#if busy}<span class="fs-spinner" aria-hidden="true"></span>{/if}
      {#if checked ? onLabel : offLabel}
        <span aria-hidden="true">{checked ? onLabel : offLabel}</span>
      {/if}
    </button>
  {/snippet}
</Field>

<style>
  button {
    display: inline-flex;
    align-items: center;
    gap: var(--space-inline);
    min-height: var(--control-height);
    min-width: 64px;
    border: 0;
    border-radius: var(--radius-control);
    background: transparent;
    cursor: pointer;
    touch-action: manipulation;
  }

  .track {
    display: inline-flex;
    flex: none;
    width: 56px;
    height: 32px;
    padding: 4px;
    border: var(--stroke-emphasis) solid var(--color-line);
    border-radius: var(--radius-pill);
    background: var(--color-raised);
  }

  .knob {
    width: 20px;
    height: 20px;
    border: var(--stroke-emphasis) solid var(--color-line);
    border-radius: 50%;
    transition: transform var(--motion-fast) var(--ease-out);
  }

  [aria-checked="true"] .track {
    border-color: var(--color-accent);
  }

  /* Position and a filled knob carry the state, so it reads without colour. */
  [aria-checked="true"] .knob {
    border-color: var(--color-accent);
    background: var(--color-accent);
    transform: translateX(24px);
  }

  [aria-disabled="true"] {
    color: var(--color-disabled-ink);
    cursor: not-allowed;
  }

  [aria-disabled="true"] .track {
    border: var(--stroke-line) dashed var(--color-disabled-line);
  }

  [aria-disabled="true"] .knob {
    border-color: var(--color-disabled-line);
  }

  [aria-disabled="true"][aria-checked="true"] .knob {
    background: var(--color-disabled-line);
  }

  @media (forced-colors: active) {
    [aria-checked="true"] .knob {
      background: Highlight;
    }
  }
</style>
