<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import type { Snippet } from "svelte";
  import { tick, untrack } from "svelte";
  import IconButton from "./IconButton.svelte";
  import { uid } from "./id";

  interface Props {
    open?: boolean;
    title: string;
    closeLabel: string;
    /** While true, neither Escape, the close button nor the backdrop closes it. */
    busy?: boolean;
    size?: "small" | "medium" | "large";
    onclose?: () => void;
    children: Snippet;
    actions?: Snippet;
  }
  let {
    open = $bindable(false),
    title,
    closeLabel,
    busy = false,
    size = "small",
    onclose,
    children,
    actions,
  }: Props = $props();

  const titleId = uid("dialog");
  let dialog: HTMLDialogElement | undefined = $state();
  let opener: Element | null = null;

  function show(element: HTMLDialogElement) {
    opener = document.activeElement;
    if (typeof element.showModal === "function") element.showModal();
    else element.setAttribute("open", "");
    void tick().then(() => {
      const first = element.querySelector<HTMLElement>("[data-autofocus]");
      (first ?? element).focus();
    });
  }

  function hide(element: HTMLDialogElement) {
    if (typeof element.close === "function") element.close();
    else element.removeAttribute("open");
    if (opener instanceof HTMLElement && opener.isConnected) opener.focus();
    opener = null;
  }

  $effect(() => {
    const element = dialog;
    if (!element) return;
    const wanted = open;
    untrack(() => {
      if (wanted && !element.open) show(element);
      else if (!wanted && element.open) hide(element);
    });
  });

  // Removing an open dialog from the page must still give focus back.
  $effect(() => () => {
    if (dialog?.open) hide(dialog);
  });

  function requestClose() {
    if (busy) return;
    open = false;
    onclose?.();
  }
</script>

<dialog
  bind:this={dialog}
  class={size}
  aria-labelledby={titleId}
  tabindex="-1"
  oncancel={(event) => {
    event.preventDefault();
    requestClose();
  }}
  onclose={() => {
    // A browser may close despite preventDefault on a repeated back gesture.
    if (!open || !dialog) return;
    if (busy) dialog.showModal?.();
    else requestClose();
  }}
  onkeydown={(event) => {
    if (event.key !== "Escape" || event.defaultPrevented) return;
    event.preventDefault();
    event.stopPropagation();
    requestClose();
  }}
  onclick={(event) => {
    if (event.target === dialog) requestClose();
  }}
>
  {#if open}
    <div class="panel">
      <header>
        <h2 id={titleId}>{title}</h2>
        <IconButton icon="close" label={closeLabel} variant="ghost" disabled={busy} onclick={requestClose} />
      </header>
      <div class="body">{@render children()}</div>
      {#if actions}<footer>{@render actions()}</footer>{/if}
    </div>
  {/if}
</dialog>

<style>
  dialog {
    width: min(420px, calc(100vw - 32px));
    max-width: none;
    max-height: min(85dvh, 100% - 32px);
    margin: auto;
    border: var(--stroke-emphasis) solid var(--color-line);
    border-radius: var(--radius-card);
    background: var(--color-surface);
    color: var(--color-ink);
    box-shadow: var(--shadow-overlay);
    overflow: hidden;
  }

  dialog[open] {
    display: flex;
    flex-direction: column;
  }

  dialog.medium {
    width: min(560px, calc(100vw - 32px));
  }

  dialog.large {
    width: min(720px, calc(100vw - 32px));
  }

  dialog::backdrop {
    background: var(--color-scrim);
  }

  .panel {
    display: flex;
    flex-direction: column;
    min-height: 0;
  }

  header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-inline);
    padding: var(--space-2) var(--space-2) var(--space-2) var(--space-4);
  }

  h2 {
    min-width: 0;
    font-size: var(--text-title);
  }

  .body {
    display: flex;
    flex-direction: column;
    gap: var(--space-stack);
    min-height: 0;
    padding: var(--space-2) var(--space-4) var(--space-4);
    overflow: auto;
    overscroll-behavior: contain;
    overflow-wrap: anywhere;
  }

  footer {
    display: flex;
    flex-wrap: wrap;
    justify-content: flex-end;
    gap: var(--space-3);
    padding: var(--space-3) var(--space-4);
    border-top: var(--stroke-line) solid var(--color-line-subtle);
  }

  /* Bottom sheet on phones, within thumb reach. */
  @media (max-width: 599px) {
    dialog,
    dialog.medium,
    dialog.large {
      width: 100vw;
      max-height: 90dvh;
      margin: auto 0 0;
      border-width: var(--stroke-emphasis) 0 0;
      border-radius: 12px 12px 0 0;
      padding-bottom: var(--safe-bottom);
    }

    footer > :global(.fs-btn) {
      flex: 1 1 8rem;
    }
  }
</style>
