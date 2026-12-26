<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import { mount, unmount } from "svelte";
  import StopControl from "./StopControl.svelte";
  import { followDialogs } from "./stop-layer";

  /* Own mount root: Svelte's delegated events keep working wherever the node is moved. */
  function host(home: HTMLElement) {
    const node = document.createElement("div");
    node.className = "stop-host";
    home.appendChild(node);
    const instance = mount(StopControl, { target: node });
    const release = followDialogs(node, home);
    return () => {
      release();
      void unmount(instance);
    };
  }
</script>

<div class="slot" {@attach host}></div>

<style>
  .slot {
    flex: none;
    min-width: 6rem;
    display: flex;
    justify-content: flex-end;
  }

  /* A dialog that hosts the button stays below it, so its close button is never covered. */
  @media (max-height: 700px), (max-width: 599px) {
    :global(dialog[open]:has(> .stop-host)) {
      margin-top: auto;
      max-height: calc(100dvh - var(--safe-top) - var(--control-height) - var(--space-5));
    }
  }

  @media (max-height: 700px) and (min-width: 600px) {
    :global(dialog[open]:has(> .stop-host)) {
      margin-top: calc(var(--safe-top) + var(--control-height) + var(--space-4));
    }
  }

  :global(.stop-host.floating) {
    position: fixed;
    top: calc(var(--safe-top) + var(--space-2));
    right: calc(var(--safe-right) + var(--space-2));
    z-index: 30;
  }
</style>
