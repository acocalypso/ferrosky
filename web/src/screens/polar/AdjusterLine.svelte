<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* What the motors do in the running alignment: one line and, while they act, their stop. */
  import { t } from "$core/i18n.svelte";
  import { Button } from "$ui";
  import { stepText, type Step } from "./adjuster";

  interface Props {
    step: Step;
    busy: boolean;
    /** Why the motors cannot be stopped from here: only offline or missing access. */
    reason: string | undefined;
    onstop: () => void;
  }
  let { step, busy, reason, onstop }: Props = $props();
</script>

<div class={["line", { warning: !step.automatic }]}>
  <p role="status">{stepText(step)}</p>
  {#if step.automatic}
    <Button variant="danger" icon="stop" explain {busy} disabledReason={reason} onclick={onstop}>
      {t("polar.adjuster.stop")}
    </Button>
  {:else if step.outcome !== "finished"}
    <p>{t("polar.adjuster.byHandNow")}</p>
  {/if}
</div>

<style>
  .line {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: center;
    gap: var(--space-inline);
    text-align: center;
    overflow-wrap: anywhere;
  }

  .warning {
    flex-direction: column;
    padding: var(--space-2);
    border: var(--stroke-emphasis) solid var(--color-warning);
    border-radius: var(--radius-control);
  }

  .line :global(.fs-btn) {
    min-height: 56px;
  }
</style>
