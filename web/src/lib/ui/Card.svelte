<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import type { Snippet } from "svelte";
  import { uid } from "./id";

  interface Props {
    title?: string;
    /** Heading level of the title. */
    level?: 2 | 3 | 4;
    actions?: Snippet;
    children: Snippet;
  }
  let { title, level = 2, actions, children }: Props = $props();
  const titleId = uid("card");
</script>

<section class="card" aria-labelledby={title ? titleId : undefined}>
  {#if title || actions}
    <header>
      {#if title}<svelte:element this={`h${level}`} id={titleId}>{title}</svelte:element>{/if}
      {#if actions}<div class="actions">{@render actions()}</div>{/if}
    </header>
  {/if}
  {@render children()}
</section>

<style>
  .card {
    display: flex;
    flex-direction: column;
    gap: var(--space-stack);
    min-width: 0;
    padding: var(--space-4);
    border: var(--stroke-line) solid var(--color-line-subtle);
    border-radius: var(--radius-card);
    background: var(--color-surface);
  }

  header {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-inline);
  }

  header > :global(:is(h2, h3, h4)) {
    font-size: var(--text-section);
    min-width: 0;
  }

  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-inline);
    margin-left: auto;
  }
</style>
