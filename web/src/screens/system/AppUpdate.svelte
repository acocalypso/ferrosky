<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* A new version of the phone app itself, apart from the daemon it talks to. */
  import {
    compareVersions,
    findUpdate,
    install,
    loadChannel,
    shellNumber,
    storeChannel,
    type AppVersion,
    type Channel,
  } from "$core/appUpdate";
  import { formatBytes, formatNumber } from "$core/format";
  import { t } from "$core/i18n.svelte";
  import { Button, Card, confirm, ProgressBar, Segmented } from "$ui";
  import { notes } from "./notes";

  let channel = $state<Channel>(loadChannel());
  let found = $state.raw<AppVersion | null>(null);
  let shell = $state(0);
  let phase = $state<"checking" | "ready" | "installing">("checking");
  let failure = $state("");
  let fraction = $state(0);

  $effect(() => {
    const controller = new AbortController();
    void check(channel, controller.signal);
    return () => controller.abort();
  });

  async function check(wanted: Channel, signal?: AbortSignal): Promise<void> {
    phase = "checking";
    failure = "";
    try {
      [found, shell] = await Promise.all([findUpdate(wanted, signal), shellNumber()]);
    } catch {
      if (signal?.aborted) return;
      found = null;
      failure = t("system.appUpdate.checkFailed");
    }
    if (!signal?.aborted) phase = "ready";
  }

  async function start(update: AppVersion): Promise<void> {
    const yes = await confirm({
      title: t("system.appUpdate.ask", { version: update.version }),
      message: t("system.appUpdate.askText"),
      confirmLabel: t("system.appUpdate.install", { version: update.version }),
      cancelLabel: t("system.cancel"),
      closeLabel: t("system.close"),
    });
    if (!yes) return;
    phase = "installing";
    fraction = 0;
    failure = "";
    try {
      await install(update, (now) => (fraction = now));
    } catch {
      failure = t("system.appUpdate.failed");
      phase = "ready";
    }
  }

  const newer = $derived(found ? compareVersions(found.version, __APP_VERSION__) : 0);
  const fits = $derived(found !== null && found.shell <= shell);
  const news = $derived(newer > 0 && found ? notes(found.notes) : []);
</script>

<Card title={t("system.appUpdate.title", { version: __APP_VERSION__ })}>
  <div class="body">
    <Segmented
      label={t("system.appUpdate.channel")}
      options={[
        { value: "stable", label: t("system.appUpdate.channel.stable") },
        { value: "test", label: t("system.appUpdate.channel.test") },
      ]}
      bind:value={() => channel, (value) => storeChannel((channel = value as Channel))}
    />
    <div aria-live="polite">
      {#if phase === "installing"}
        <ProgressBar label={t("system.appUpdate.downloading")} value={fraction} valueText={`${formatNumber(fraction * 100, 0)} %`} />
      {:else if failure}
        <p class="problem">{failure}</p>
      {:else if phase === "ready"}
        {#if !found}
          <p>{t(channel === "stable" ? "system.appUpdate.none" : "system.appUpdate.noneTest")}</p>
        {:else if !fits}
          <p>{t("system.appUpdate.shell", { version: found.version })}</p>
        {:else if newer > 0}
          <p>{t("system.appUpdate.available", { version: found.version, size: formatBytes(found.size) })}</p>
        {:else}
          <p>{newer === 0 ? t("system.appUpdate.current") : t("system.appUpdate.older", { version: found.version })}</p>
        {/if}
      {/if}
    </div>
    <div class="actions">
      {#if found && fits && phase === "ready"}
        {const update = $derived(found)}
        <Button variant={newer > 0 ? "primary" : "secondary"} onclick={() => void start(update)}>
          {newer > 0
            ? t("system.appUpdate.install", { version: update.version })
            : newer === 0
              ? t("system.appUpdate.again")
              : t("system.appUpdate.back", { version: update.version })}
        </Button>
      {/if}
      {#if phase !== "installing"}
        <Button busy={phase === "checking"} onclick={() => void check(channel)}>{t("system.update.check")}</Button>
      {/if}
    </div>
    {#if news.length > 0}
      <details>
        <summary>{t("system.update.changes")}</summary>
        {#each news as note, i (i)}
          {#if note.kind === "heading"}<p><strong>{note.text}</strong></p>{:else}<p>{note.text}</p>{/if}
        {/each}
      </details>
    {/if}
  </div>
</Card>

<style>
  .body {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-2);
  }
  .problem {
    color: var(--color-danger);
  }
  p {
    margin: 0;
    overflow-wrap: anywhere;
  }
  details p {
    margin-top: var(--space-2);
  }
</style>
