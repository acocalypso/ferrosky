<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import Field from "./Field.svelte";
  import { formatNumber, pageSeparator, parseNumber, type DecimalSeparator } from "./number";

  interface Props {
    label: string;
    /** `null` means empty. */
    value?: number | null;
    unit?: string;
    min?: number;
    max?: number;
    /** Fixed decimals; a typed number is rounded to them. */
    decimals?: number;
    decimalSeparator?: DecimalSeparator;
    help?: string;
    error?: string;
    /** Shown when the text is not a number. */
    invalidText: string;
    /** Shown when the number is outside `min` and `max`; defaults to `invalidText`. */
    rangeText?: string;
    placeholder?: string;
    disabled?: boolean;
    disabledReason?: string;
    required?: boolean;
    /** On blur or Enter with a new valid number (or `null` when cleared). */
    onchange?: (value: number | null) => void;
  }
  let {
    label,
    value = $bindable(null),
    unit,
    min,
    max,
    decimals,
    decimalSeparator = pageSeparator(),
    help,
    error,
    invalidText,
    rangeText,
    placeholder,
    disabled = false,
    disabledReason,
    required = false,
    onchange,
  }: Props = $props();

  let draft = $state("");
  let editing = $state(false);
  let problem = $state("");

  $effect.pre(() => {
    // A new value from outside never replaces text the user has not committed yet.
    const text = formatNumber(value, decimals, decimalSeparator);
    if (!editing) draft = text;
  });

  function commit() {
    if (!editing) return;
    const empty = draft.trim() === "";
    const typed = empty ? null : parseNumber(draft);
    // What the field shows afterwards is what it stands for: 2.5 frames are 3 frames.
    const next = typed === null || decimals === undefined ? typed : Number(typed.toFixed(decimals));
    if ((empty && required) || (!empty && next === null)) {
      problem = invalidText;
      return;
    }
    if (next !== null && ((min !== undefined && next < min) || (max !== undefined && next > max))) {
      problem = rangeText ?? invalidText;
      return;
    }
    problem = "";
    const changed = next !== value;
    value = next;
    editing = false;
    draft = formatNumber(next, decimals, decimalSeparator);
    if (changed) onchange?.(next);
  }

  function keydown(event: KeyboardEvent) {
    if (event.key === "Enter") {
      commit();
    } else if (event.key === "Escape" && editing) {
      event.preventDefault();
      event.stopPropagation();
      editing = false;
      problem = "";
      draft = formatNumber(value, decimals, decimalSeparator);
    }
  }
</script>

<Field {label} {unit} {help} error={problem || error} {disabledReason}>
  {#snippet control({ id, describedby, invalid })}
    <!-- A text field: no spinner, no change on mouse wheel, and both decimal marks work. -->
    <input
      {id}
      class="fs-input tabular"
      type="text"
      inputmode={min !== undefined && min >= 0 ? "decimal" : "text"}
      autocomplete="off"
      spellcheck="false"
      value={draft}
      {placeholder}
      {required}
      disabled={disabled || Boolean(disabledReason)}
      aria-describedby={describedby}
      aria-invalid={invalid}
      data-refused={problem ? "" : undefined}
      oninput={(event) => {
        draft = event.currentTarget.value;
        editing = true;
        problem = "";
      }}
      onblur={commit}
      onkeydown={keydown}
    />
  {/snippet}
</Field>
