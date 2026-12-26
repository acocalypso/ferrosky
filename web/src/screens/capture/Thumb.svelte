<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* A thumbnail that holds its picture only while it is on or near the screen. */
  import { image } from "$core/api";
  import { Icon } from "$ui";

  interface Props {
    id: string;
    label: string;
    current: boolean;
    /** Show it turned by half a turn (taken after a meridian flip). */
    rotated?: boolean;
    onselect: () => void;
  }
  let { id, label, current, rotated = false, onselect }: Props = $props();

  let button: HTMLButtonElement | undefined = $state();
  let near = $state(false);
  let url = $state("");
  let gone = $state(false);

  $effect(() => {
    if (!button) return;
    if (!globalThis.IntersectionObserver) {
      near = true;
      return;
    }
    const observer = new IntersectionObserver(
      (entries) => (near = entries.some((e) => e.isIntersecting)),
      { rootMargin: "200px" },
    );
    observer.observe(button);
    return () => observer.disconnect();
  });

  $effect(() => {
    if (!near) return;
    const controller = new AbortController();
    let made = "";
    gone = false;
    image(`/images/${id}/thumbnail`, controller.signal).then(
      (blob) => {
        if (!controller.signal.aborted) url = made = URL.createObjectURL(blob);
      },
      () => {
        // Frames of alignments and focus runs are only kept for a short time.
        gone = !controller.signal.aborted;
      },
    );
    return () => {
      controller.abort();
      url = "";
      if (made) URL.revokeObjectURL(made);
    };
  });
</script>

<button bind:this={button} type="button" aria-label={label} aria-current={current ? "true" : undefined} onclick={onselect}>
  {#if url}<img class={{ rotated }} src={url} alt="" />{:else if gone}<Icon name="image" size={20} />{/if}
</button>

<style>
  button {
    display: grid;
    place-content: center;
    width: 5.5rem;
    height: 4.25rem;
    overflow: hidden;
    background: var(--color-viewport);
    border: var(--stroke-emphasis) solid var(--color-line-subtle);
    color: var(--color-ink-muted);
    cursor: pointer;
  }

  button[aria-current="true"] {
    border-color: var(--color-accent);
    border-width: var(--stroke-focus);
  }

  img {
    width: 100%;
    height: 100%;
    object-fit: cover;
  }

  .rotated {
    transform: rotate(180deg);
  }
</style>
