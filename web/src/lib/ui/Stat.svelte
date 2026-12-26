<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import type { Tone } from "./types";
  import Icon from "./Icon.svelte";
  import { toneIcon } from "./tone";

  interface Props {
    label: string;
    /** Already formatted text or a number; `null` shows `missingText`. */
    value: string | number | null | undefined;
    unit?: string;
    hint?: string;
    tone?: Tone;
    missingText?: string;
  }
  let { label, value, unit, hint, tone = "neutral", missingText = "-" }: Props = $props();
  const missing = $derived(value === null || value === undefined || value === "");
  /** A word such as "Closed" is not a reading: text size, so that it does not break. */
  const word = $derived(missing || (typeof value === "string" && !/\d/.test(value)));
</script>

<dl class="stat {tone}">
  <dt>
    {#if tone !== "neutral"}<Icon name={toneIcon[tone]} size={16} />{/if}
    <span>{label}</span>
  </dt>
  <dd class={["value tabular", { word }]}>
    {missing ? missingText : value}{#if unit && !missing}<span class="unit">{unit}</span>{/if}
  </dd>
  {#if hint}<dd class="hint">{hint}</dd>{/if}
</dl>

<style>
  .stat {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }

  dt {
    display: flex;
    align-items: center;
    gap: var(--space-1);
    color: var(--color-ink-muted);
    font-size: var(--text-caption);
  }

  .value {
    font-size: var(--text-readout);
    line-height: 1.2;
    overflow-wrap: anywhere;
  }

  .value.word {
    font-size: var(--text-body);
  }

  .unit {
    margin-left: var(--space-1);
    font-size: var(--text-body);
  }

  .hint {
    color: var(--color-ink-muted);
    font-size: var(--text-caption);
  }

  .success .value,
  .success dt {
    color: var(--color-success);
  }

  .warning :is(.value, dt),
  .attention :is(.value, dt) {
    color: var(--color-warning);
  }

  .danger :is(.value, dt) {
    color: var(--color-danger);
    font-weight: var(--weight-strong);
  }
</style>
