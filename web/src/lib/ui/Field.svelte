<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import type { Snippet } from "svelte";
  import Icon from "./Icon.svelte";
  import { uid } from "./id";

  interface Control {
    id: string;
    labelId: string;
    describedby: string | undefined;
    invalid: boolean;
  }
  interface Props {
    label: string;
    unit?: string;
    error?: string;
    help?: string;
    /** Shown as text under the control, so touch and keyboard users see it. */
    disabledReason?: string;
    /** The label names a group or a button instead of pointing at an input with `for`. */
    group?: boolean;
    /** Keep the accessible name when a heading already gives visual context. */
    hideLabel?: boolean;
    control: Snippet<[Control]>;
  }
  let { label, unit, error, help, disabledReason, group = false, hideLabel = false, control }: Props = $props();

  const id = uid("field");
  const describedby = $derived(
    [
      unit && `${id}-unit`,
      error && `${id}-error`,
      disabledReason && `${id}-reason`,
      help && `${id}-help`,
    ]
      .filter(Boolean)
      .join(" ") || undefined,
  );
</script>

<div class="field">
  <svelte:element
    this={group ? "span" : "label"}
    id="{id}-label"
    class={["label", hideLabel && "sr-only"]}
    for={group ? undefined : id}>{label}</svelte:element
  >
  <div class="row">
    <div class="control">
      {@render control({ id, labelId: `${id}-label`, describedby, invalid: Boolean(error) })}
    </div>
    {#if unit}<span class="unit" id="{id}-unit">{unit}</span>{/if}
  </div>
  {#if error}
    <p class="error" id="{id}-error" role="alert"><Icon name="alert" size={16} /><span>{error}</span></p>
  {/if}
  {#if disabledReason}<p class="note" id="{id}-reason">{disabledReason}</p>{/if}
  {#if help}<p class="note" id="{id}-help">{help}</p>{/if}
</div>

<style>
  .field {
    display: flex;
    flex-direction: column;
    gap: var(--space-1);
    min-width: 0;
  }

  .label {
    font-size: var(--text-label);
    font-weight: var(--weight-strong);
    overflow-wrap: anywhere;
  }

  .row {
    display: flex;
    align-items: center;
    gap: var(--space-inline);
  }

  .control {
    flex: 1;
    min-width: 0;
  }

  .unit {
    flex: none;
    color: var(--color-ink-muted);
  }

  .error,
  .note {
    display: flex;
    gap: var(--space-1);
    font-size: var(--text-caption);
    overflow-wrap: anywhere;
  }

  .error {
    color: var(--color-danger);
    font-weight: var(--weight-strong);
  }

  .note {
    color: var(--color-ink-muted);
  }
</style>
