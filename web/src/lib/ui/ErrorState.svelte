<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import Button from "./Button.svelte";
  import Icon from "./Icon.svelte";

  interface Props {
    title: string;
    message: string;
    retryLabel?: string;
    onretry?: () => void;
    /** The retry is running. */
    busy?: boolean;
  }
  let { title, message, retryLabel, onretry, busy = false }: Props = $props();
</script>

<div class="error" role="alert">
  <Icon name="alert" size={32} />
  <div class="body">
    <p class="title">{title}</p>
    <p>{message}</p>
    {#if retryLabel && onretry}<Button {busy} onclick={() => onretry()}>{retryLabel}</Button>{/if}
  </div>
</div>

<style>
  .error {
    display: flex;
    gap: var(--space-3);
    padding: var(--space-3);
    border: var(--stroke-focus) solid var(--color-danger);
    border-radius: var(--radius-card);
    color: var(--color-ink);
  }

  .error > :global(svg) {
    color: var(--color-danger);
  }

  .body {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: var(--space-stack);
    min-width: 0;
    overflow-wrap: anywhere;
  }

  .title {
    font-size: var(--text-section);
    font-weight: var(--weight-strong);
  }
</style>
