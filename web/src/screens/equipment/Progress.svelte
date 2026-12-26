<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* Progress of a running motion or ramp, with its halt. Stopping never asks. */
  import { t } from "$core/i18n.svelte";
  import { Button, ProgressBar } from "$ui";

  interface Props {
    label: string;
    fraction?: number | null | undefined;
    haltLabel?: string;
    onhalt?: () => void;
    halting?: boolean;
    reason?: string | undefined;
  }
  let { label, fraction = null, haltLabel, onhalt, halting = false, reason }: Props = $props();
</script>

<div class="progress">
  <ProgressBar {label} value={fraction} valueText={fraction == null ? "" : t("equipment.percent", { n: Math.round(fraction * 100) })} />
  {#if haltLabel && onhalt}
    <Button variant="danger" icon="stop" block busy={halting} {...reason ? { disabledReason: reason } : {}} onclick={onhalt}>{haltLabel}</Button>
  {/if}
</div>

<style>
  .progress {
    display: flex;
    flex-direction: column;
    gap: var(--space-2);
  }
</style>
