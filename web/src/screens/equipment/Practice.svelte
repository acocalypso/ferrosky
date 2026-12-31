<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* Learn Ferrosky without a telescope: simulated devices in the empty slots. */
  import { api, unwrap } from "$core/api";
  import { t } from "$core/i18n.svelte";
  import { resource } from "$core/resource.svelte";
  import { session } from "$core/session.svelte";
  import { Button, confirm } from "$ui";
  import { blocked, fail } from "./live.svelte";

  interface Props {
    /** Nothing may be connected while the devices change. */
    connected: boolean;
    sequenceRunning: boolean;
  }
  let { connected, sequenceRunning }: Props = $props();

  const features = resource((signal) => unwrap(api.GET("/system/capabilities", { signal })));
  const on = $derived(features.data?.simulatorEnabled === true);
  const own = $derived(features.data?.practice === true);
  let busy = $state(false);
  const reason = $derived(
    blocked() ??
      (!session.can("admin")
        ? t("equipment.needAdmin")
        : sequenceRunning
          ? t("equipment.practice.sequence")
          : connected && !on
            ? t("equipment.practice.connected")
            : undefined),
  );

  async function change(enabled: boolean): Promise<void> {
    const key = enabled ? "start" : "stop";
    const agreed = await confirm({
      title: t(`equipment.practice.${key}`),
      message: t(`equipment.practice.${key}Detail`),
      confirmLabel: t(`equipment.practice.${key}`),
      cancelLabel: t("equipment.practice.cancel"),
      closeLabel: t("equipment.close"),
    });
    if (!agreed) return;
    busy = true;
    try {
      await unwrap(api.PUT("/system/practice", { body: { enabled } }));
    } catch (error) {
      fail(error);
      busy = false;
    }
  }

  // The service comes back with the change: read it again then.
  let gone = false;
  $effect(() => {
    if (session.phase !== "online") gone = true;
    else if (gone) {
      gone = false;
      busy = false;
      void features.reload();
    }
  });
</script>

{#snippet button()}
  <Button {busy} {...reason ? { disabledReason: reason } : {}} onclick={() => void change(!own)}>
    {t(own ? "equipment.practice.stop" : "equipment.practice.start")}
  </Button>
{/snippet}

{#if on}
  <div class="on">
    <p>{t(own ? "equipment.practice.on" : "equipment.practice.onByFile")}</p>
    {#if own}{@render button()}{/if}
  </div>
{:else if features.data}
  <details>
    <summary>{t("equipment.practice.title")}</summary>
    <p>{t("equipment.practice.about")}</p>
    {@render button()}
  </details>
{/if}

<style>
  .on {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-2) var(--space-4);
    margin-bottom: var(--space-section);
    padding: var(--space-3);
    border: var(--stroke-line) solid var(--color-line);
    border-radius: var(--radius-card);
  }

  details {
    margin-bottom: var(--space-section);
  }

  summary {
    display: flex;
    align-items: center;
    min-height: var(--hit-min);
    font-weight: var(--weight-strong);
    cursor: pointer;
  }

  details p {
    max-width: 60ch;
    margin-bottom: var(--space-3);
  }
</style>
