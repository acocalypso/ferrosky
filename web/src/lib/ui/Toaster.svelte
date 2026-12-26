<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import Icon from "./Icon.svelte";
  import IconButton from "./IconButton.svelte";
  import { dismissToast, toasts } from "./toast.svelte";
  import { toneIcon } from "./tone";

  interface Props {
    /** Accessible name of the message region. */
    label: string;
    dismissLabel: string;
  }
  let { label, dismissLabel }: Props = $props();
  let region: HTMLElement | undefined = $state();
  let shown = 0;

  // The top layer keeps messages visible above an open dialog.
  $effect(() => {
    const count = toasts.items.length;
    if (!region || typeof region.showPopover !== "function") return;
    const open = region.matches(":popover-open");
    if (open && (count === 0 || count > shown)) region.hidePopover();
    if (count > 0 && (!open || count > shown)) region.showPopover();
    shown = count;
  });
</script>

<div bind:this={region} class="toaster" popover="manual" role="region" aria-label={label}>
  <div aria-live="polite">
    {#each toasts.items as item (item.id)}
      <div class="toast {item.tone}">
        <Icon name={toneIcon[item.tone]} />
        <div class="content">
          <span class="text">{item.text}</span>
          {#if item.actionLabel}
            <button
              type="button"
              class="fs-btn"
              onclick={() => {
                item.onaction?.();
                dismissToast(item.id);
              }}>{item.actionLabel}</button
            >
          {/if}
        </div>
        <IconButton icon="close" label={dismissLabel} variant="ghost" onclick={() => dismissToast(item.id)} />
      </div>
    {/each}
  </div>
</div>

<style>
  .toaster {
    position: fixed;
    inset: auto 0 calc(var(--toast-offset, 0px) + var(--safe-bottom)) auto;
    width: min(26rem, 100%);
    max-height: 60dvh;
    margin: 0;
    padding: var(--space-2);
    border: 0;
    background: transparent;
    color: var(--color-ink);
    overflow: auto;
    pointer-events: none;
    z-index: 20;
  }

  .toaster > div {
    display: flex;
    flex-direction: column;
    gap: var(--space-2);
  }

  .toast {
    display: flex;
    align-items: center;
    gap: var(--space-inline);
    padding: var(--space-1) var(--space-1) var(--space-1) var(--space-3);
    border: var(--stroke-emphasis) solid var(--color-line);
    border-radius: var(--radius-card);
    background: var(--color-raised);
    box-shadow: var(--shadow-overlay);
    pointer-events: auto;
  }

  .content {
    display: flex;
    flex: 1;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-inline);
    min-width: 0;
  }

  .text {
    min-width: 0;
    overflow-wrap: anywhere;
  }

  .success {
    border-color: var(--color-success);
  }

  .warning,
  .attention {
    border-color: var(--color-warning);
    border-style: dashed;
  }

  .danger {
    border: var(--stroke-focus) solid var(--color-danger);
    font-weight: var(--weight-strong);
  }
</style>
