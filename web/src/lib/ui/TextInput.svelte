<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import type { HTMLInputAttributes } from "svelte/elements";
  import Field from "./Field.svelte";

  interface Props {
    label: string;
    value?: string;
    type?: "text" | "password" | "search" | "url" | "email";
    unit?: string;
    help?: string;
    error?: string;
    placeholder?: string;
    disabled?: boolean;
    disabledReason?: string;
    readonly?: boolean;
    required?: boolean;
    name?: string;
    autocomplete?: HTMLInputAttributes["autocomplete"];
    inputmode?: HTMLInputAttributes["inputmode"];
    maxlength?: number;
    /** Every keystroke. */
    oninput?: (value: string) => void;
    /** On blur or Enter, when the text changed. */
    onchange?: (value: string) => void;
  }
  let {
    label,
    value = $bindable(""),
    type = "text",
    unit,
    help,
    error,
    placeholder,
    disabled = false,
    disabledReason,
    readonly = false,
    required = false,
    name,
    autocomplete = "off",
    inputmode,
    maxlength,
    oninput,
    onchange,
  }: Props = $props();
</script>

<Field {label} {unit} {help} {error} {disabledReason}>
  {#snippet control({ id, describedby, invalid })}
    <input
      {id}
      class="fs-input"
      {type}
      {value}
      {name}
      {placeholder}
      {autocomplete}
      {inputmode}
      {maxlength}
      {readonly}
      {required}
      spellcheck="false"
      autocapitalize="off"
      disabled={disabled || Boolean(disabledReason)}
      aria-describedby={describedby}
      aria-invalid={invalid}
      oninput={(event) => {
        value = event.currentTarget.value;
        oninput?.(value);
      }}
      onchange={(event) => onchange?.(event.currentTarget.value)}
    />
  {/snippet}
</Field>
