<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /*
   * Why a button is unavailable. The text is always in the accessibility tree; the bubble shows
   * on tap, keyboard focus and hover.
   */
  import { tick } from "svelte";

  interface Props {
    id: string;
    text: string;
    anchor: HTMLElement | undefined;
    open: boolean;
  }
  let { id, text, anchor, open = $bindable() }: Props = $props();
  let bubble: HTMLElement | undefined = $state();

  $effect(() => {
    if (!open || !bubble || !anchor) return;
    void text;
    void tick().then(() => {
      if (!bubble || !anchor) return;
      const at = anchor.getBoundingClientRect();
      const own = bubble.getBoundingClientRect();
      const left = Math.min(Math.max(8, at.left), window.innerWidth - own.width - 8);
      const below = at.bottom + 8;
      const top = below + own.height > window.innerHeight ? at.top - own.height - 8 : below;
      bubble.style.left = `${Math.max(8, left)}px`;
      bubble.style.top = `${Math.max(8, top)}px`;
    });
    const close = (event: Event) => {
      if (event.target instanceof Node && anchor?.contains(event.target)) return;
      open = false;
    };
    document.addEventListener("pointerdown", close);
    // Keyboard focus may have just scrolled the button into view; that must not close it.
    const frame = requestAnimationFrame(() => document.addEventListener("scroll", close, true));
    return () => {
      cancelAnimationFrame(frame);
      document.removeEventListener("pointerdown", close);
      document.removeEventListener("scroll", close, true);
    };
  });
</script>

<span bind:this={bubble} {id} class={open ? "bubble" : "sr-only"} role="tooltip">{text}</span>

<style>
  .bubble {
    position: fixed;
    z-index: 30;
    width: max-content;
    max-width: min(20rem, calc(100vw - 16px));
    padding: var(--space-2) var(--space-3);
    border: var(--stroke-emphasis) solid var(--color-line);
    border-radius: var(--radius-control);
    background: var(--color-raised);
    color: var(--color-ink);
    box-shadow: var(--shadow-overlay);
    font-size: var(--text-body);
    font-weight: var(--weight-body);
    line-height: var(--line-height);
    text-align: left;
    white-space: normal;
  }
</style>
