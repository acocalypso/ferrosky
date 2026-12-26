<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* The stop button and its outcome. Mounted once; `stop-layer.ts` moves it into open dialogs. */
  import { problemText, t } from "$core/i18n.svelte";
  import { session } from "$core/session.svelte";
  import { Button, Icon, IconButton } from "$ui";
  import { stop, type Step } from "./stop.svelte";

  const blocked = $derived(session.can("control") ? undefined : t("shell.stop.readOnly"));
  const failed = $derived(stop.steps.filter((step) => step.status === "failed"));
  const done = $derived(stop.steps.filter((step) => step.status === "done"));

  function stepName(step: Step): string {
    const key = `shell.step.${step.step}`;
    const name = t(key);
    return name === key ? step.step.replaceAll("_", " ") : name;
  }
</script>

<div class="stop">
  <Button variant="danger" icon="stop" busy={stop.phase === "pending" && !stop.retryReady} disabledReason={blocked} onclick={() => void stop.run()}>
    {t("shell.stop.label")}
  </Button>
  {#if stop.phase !== "idle"}
    <div class="outcome {stop.phase}" role={stop.phase === "failed" ? "alert" : "status"}>
      <div class="head">
        {#if stop.phase !== "pending"}<Icon name={stop.phase === "done" ? "check" : "alert"} />{/if}
        <p>{stop.retryReady ? t("shell.stop.retry") : t(`shell.stop.${stop.phase}`)}</p>
        {#if stop.phase !== "pending"}
          <IconButton icon="close" variant="ghost" label={t("shell.dismiss")} onclick={() => stop.dismiss()} />
        {/if}
      </div>
      {#if stop.error}<p>{problemText(stop.error)}</p>{/if}
      {#if failed.length > 0}
        <ul>
          {#each failed as step (step.step)}<li><strong>{stepName(step)}:</strong> {step.message}</li>{/each}
        </ul>
      {/if}
      {#if done.length > 0}
        <p>{t("shell.stop.stopped", { list: done.map(stepName).join(", ") })}</p>
      {/if}
    </div>
  {/if}
</div>

<style>
  .stop :global(.fs-btn.fs-danger) {
    font-weight: var(--weight-strong);
    white-space: nowrap;
  }

  .outcome {
    position: fixed;
    top: calc(var(--safe-top) + var(--space-2) + var(--control-height) + var(--space-2));
    right: calc(var(--safe-right) + var(--space-2));
    z-index: 30;
    width: min(22rem, calc(100vw - 16px));
    max-height: 50dvh;
    overflow: auto;
    padding: var(--space-2) var(--space-3);
    border: var(--stroke-emphasis) solid var(--color-line);
    border-radius: var(--radius-card);
    background: var(--color-raised);
    color: var(--color-ink);
    box-shadow: var(--shadow-overlay);
    text-align: left;
    overflow-wrap: anywhere;
  }

  .outcome.failed {
    border: var(--stroke-focus) solid var(--color-danger);
  }

  .head {
    display: flex;
    align-items: center;
    gap: var(--space-2);
  }

  .head p {
    flex: 1;
    font-weight: var(--weight-strong);
  }

  ul {
    padding-left: var(--space-5);
  }
</style>
