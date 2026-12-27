<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* Below the live controls: the settings of the profile, and what only the driver knows. */
  import { t } from "$core/i18n.svelte";
  import ProfileSheet from "../../lib/profile/ProfileSheet.svelte";
  import { devices, type CameraCaps } from "../../lib/profile/sheets";
  import DriverProperties from "./DriverProperties.svelte";
  import type { Kind } from "./kinds";

  let { kind, camera }: { kind: Kind; camera?: CameraCaps | undefined } = $props();
  let open = $state(false);
  const page = $derived(devices[kind]);
</script>

<details class="settings" bind:open>
  <summary>{t(page.name)}</summary>
  {#if open}<div class="body"><ProfileSheet {page} {camera} /></div>{/if}
</details>
{#if kind !== "guider"}<DriverProperties {kind} />{/if}

<style>
  .body {
    padding: var(--space-2) 0;
  }
</style>
