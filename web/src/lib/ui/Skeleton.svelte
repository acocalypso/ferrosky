<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  interface Props {
    /** Announced to screen readers, for example "Loading images". */
    label: string;
    /** Number of placeholder lines. */
    lines?: number;
    /** A single block of this height in pixels instead of lines. */
    height?: number;
  }
  let { label, lines = 3, height }: Props = $props();
</script>

<div class="skeleton" role="status">
  <span class="sr-only">{label}</span>
  {#if height}
    <div class="shape" style:height="{height}px" aria-hidden="true"></div>
  {:else}
    {#each { length: lines }, index (index)}
      <div class="shape line" aria-hidden="true"></div>
    {/each}
  {/if}
</div>

<style>
  .skeleton {
    display: flex;
    flex-direction: column;
    gap: var(--space-2);
  }

  /* Static: a pulsing field would cost dark adaptation and battery. */
  .shape {
    border: var(--stroke-line) solid var(--color-line-subtle);
    border-radius: var(--radius-control);
    background: var(--color-raised);
  }

  .line {
    height: 16px;
  }

  .line:last-child:not(:first-of-type) {
    width: 60%;
  }
</style>
