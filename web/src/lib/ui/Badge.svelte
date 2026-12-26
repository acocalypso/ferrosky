<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import Icon from "./Icon.svelte";
  import type { IconName } from "./icons";
  import { toneIcon } from "./tone";
  import type { Tone } from "./types";

  interface Props {
    label: string;
    tone?: Tone;
    /** Replaces the tone's glyph. */
    icon?: IconName;
  }
  let { label, tone = "neutral", icon }: Props = $props();
  const glyph = $derived(icon ?? (tone === "neutral" ? undefined : toneIcon[tone]));
</script>

<span class="badge {tone}">
  {#if glyph}<Icon name={glyph} size={16} />{/if}
  <span>{label}</span>
</span>

<style>
  .badge {
    display: inline-flex;
    align-items: center;
    gap: var(--space-1);
    max-width: 100%;
    padding: var(--space-1) var(--space-2);
    border: var(--stroke-line) solid var(--color-line);
    border-radius: var(--radius-pill);
    font-size: var(--text-caption);
    font-weight: var(--weight-strong);
    line-height: 1.2;
    overflow-wrap: anywhere;
  }

  .success {
    color: var(--color-success);
    border-color: var(--color-success);
  }

  .warning,
  .attention {
    color: var(--color-warning);
    border: var(--stroke-emphasis) dashed var(--color-warning);
  }

  .danger {
    color: var(--color-danger);
    border: var(--stroke-focus) solid var(--color-danger);
  }
</style>
