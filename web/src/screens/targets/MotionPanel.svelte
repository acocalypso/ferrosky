<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* Progress, cancel and the result of a slew or centring. */
  import { formatNumber } from "$core/format";
  import { problemText, t } from "$core/i18n.svelte";
  import { Button, ProgressBar, toast } from "$ui";
  import { motion, phase } from "./motion.svelte";

  let { disabledReason }: { disabledReason: string | undefined } = $props();

  const current = $derived(motion.current);
  const run = $derived(current?.run);
  let cancelling = $state(false);
  const title = $derived(
    current
      ? t(`targets.motion.${current.kind}`, { name: current.name || t("targets.motion.other") })
      : "",
  );
  const result = $derived(
    run?.state === "succeeded" && current?.kind === "center"
      ? (run.job?.result as unknown as { errorArcsec: number; iterations: number })
      : null,
  );

  $effect(() => {
    if (!run?.running) cancelling = false;
  });

  async function cancel() {
    cancelling = true;
    try {
      await run?.cancel();
    } catch (error) {
      cancelling = false;
      toast({ tone: "danger", text: problemText(error) });
    }
  }
</script>

{#if current && run}
  <section class={["motion", { failed: run.state === "failed" }]} aria-label={title} data-testid="motion">
    <p class="title">{title}</p>
    {#if run.running}
      <ProgressBar label={cancelling ? t("targets.motion.cancelling") : phase(run.progress?.message)} value={run.progress?.fraction ?? null} />
      <Button variant="danger" icon="stop" busy={cancelling} {...disabledReason ? { disabledReason } : {}} onclick={() => void cancel()}>{t("targets.motion.cancel")}</Button>
    {:else}
      <p role="status">
        {#if result}
          {t("targets.motion.centered", { error: formatNumber(result.errorArcsec, 1), count: result.iterations })}
        {:else if run.state === "succeeded"}
          {t("targets.motion.slewed")}
        {:else if run.state === "cancelled"}
          {t("targets.motion.cancelled")}
        {:else}
          {t("targets.motion.failed", { error: problemText(run.error) })}
        {/if}
      </p>
      <Button onclick={() => motion.dismiss()}>{t("targets.close")}</Button>
    {/if}
  </section>
{/if}

<style>
  .motion {
    display: flex;
    flex-direction: column;
    gap: var(--space-2);
    min-width: 0;
    padding: var(--space-3);
    border: var(--stroke-emphasis) solid var(--color-attention);
    border-radius: var(--radius-card);
    background: var(--color-surface);
    overflow-wrap: anywhere;
  }
  .failed {
    border-color: var(--color-danger);
  }
  .title {
    font-weight: var(--weight-strong);
  }
</style>
