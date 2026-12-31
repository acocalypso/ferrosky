<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* The name on the card of a connected device, and the button that changes it. */
  import type { Schemas } from "$core/api";
  import { t } from "$core/i18n.svelte";
  import { Button } from "$ui";
  import type { Kind } from "./kinds";
  import RenameDialog from "./RenameDialog.svelte";

  interface Props {
    kind: Kind;
    device: Schemas["DeviceDescriptorDto"] | null | undefined;
  }
  let { kind, device }: Props = $props();
  let renaming = $state(false);
</script>

{#if device}
  <div class="row">
    <p>{device.displayName}</p>
    <Button variant="ghost" aria-label={t("equipment.name.title", { device: device.displayName })} onclick={() => (renaming = true)}>
      {t("equipment.name.rename")}
    </Button>
  </div>
  {#if renaming}
    <RenameDialog {kind} deviceId={device.id} own={device.renamed ? device.displayName : null} driver={device.name} onclose={() => (renaming = false)} />
  {/if}
{/if}

<style>
  .row {
    display: flex;
    gap: var(--space-2);
    align-items: center;
    justify-content: space-between;
  }
  p {
    min-width: 0;
    color: var(--color-ink-muted);
    overflow-wrap: anywhere;
  }
</style>
