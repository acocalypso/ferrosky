<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import Field from "./Field.svelte";

  interface Props {
    label: string;
    value?: number;
    min?: number;
    max?: number;
    step?: number;
    unit?: string;
    /** Text for a value, for example with fixed decimals. */
    format?: (value: number) => string;
    help?: string;
    error?: string;
    disabled?: boolean;
    disabledReason?: string;
    /** While dragging. */
    oninput?: (value: number) => void;
    /** When the handle is released. */
    onchange?: (value: number) => void;
  }
  let {
    label,
    value = $bindable(0),
    min = 0,
    max = 100,
    step = 1,
    unit,
    format = String,
    help,
    error,
    disabled = false,
    disabledReason,
    oninput,
    onchange,
  }: Props = $props();

  const text = $derived(unit ? `${format(value)} ${unit}` : format(value));
</script>

<Field {label} {help} {error} {disabledReason}>
  {#snippet control({ id, describedby, invalid })}
    <div class="row">
      <input
        {id}
        type="range"
        {min}
        {max}
        {step}
        {value}
        disabled={disabled || Boolean(disabledReason)}
        aria-describedby={describedby}
        aria-invalid={invalid ? "true" : undefined}
        aria-valuetext={text}
        oninput={(event) => {
          value = event.currentTarget.valueAsNumber;
          oninput?.(value);
        }}
        onchange={(event) => onchange?.(event.currentTarget.valueAsNumber)}
      />
      <span class="value tabular" aria-hidden="true">{text}</span>
    </div>
  {/snippet}
</Field>

<style>
  .row {
    display: flex;
    align-items: center;
    gap: var(--space-3);
  }

  .value {
    flex: none;
    min-width: 4.5em;
    text-align: right;
  }

  input {
    flex: 1;
    min-width: 0;
    height: var(--control-height);
    appearance: none;
    background: transparent;
    cursor: pointer;
    touch-action: pan-y;
  }

  input::-webkit-slider-runnable-track {
    height: 8px;
    border: var(--stroke-line) solid var(--color-line);
    border-radius: var(--radius-pill);
    background: var(--color-raised);
  }

  input::-moz-range-track {
    height: 6px;
    border: var(--stroke-line) solid var(--color-line);
    border-radius: var(--radius-pill);
    background: var(--color-raised);
  }

  input::-webkit-slider-thumb {
    appearance: none;
    width: 28px;
    height: 28px;
    margin-top: -11px;
    border: var(--stroke-focus) solid var(--color-surface);
    border-radius: 50%;
    background: var(--color-accent);
  }

  input::-moz-range-thumb {
    width: 22px;
    height: 22px;
    border: var(--stroke-focus) solid var(--color-surface);
    border-radius: 50%;
    background: var(--color-accent);
  }

  input:disabled {
    cursor: not-allowed;
  }

  input:disabled::-webkit-slider-thumb {
    background: var(--color-disabled-line);
  }

  input:disabled::-moz-range-thumb {
    background: var(--color-disabled-line);
  }

  @media (forced-colors: active) {
    input {
      appearance: auto;
    }
  }
</style>
