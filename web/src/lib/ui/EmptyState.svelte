<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import type { Snippet } from "svelte";
  import Icon from "./Icon.svelte";
  import type { IconName } from "./icons";

  interface Props {
    title: string;
    message?: string;
    icon?: IconName;
    action?: Snippet;
  }
  let { title, message, icon, action }: Props = $props();
</script>

<div class="state">
  {#if icon}<Icon name={icon} size={40} />{/if}
  <p class="title">{title}</p>
  {#if message}<p>{message}</p>{/if}
  {#if action}<div>{@render action()}</div>{/if}
</div>

<style>
  .state {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: var(--space-stack);
    padding: var(--space-region) var(--space-4);
    text-align: center;
    overflow-wrap: anywhere;
  }

  .title {
    font-size: var(--text-section);
    font-weight: var(--weight-strong);
  }
</style>
