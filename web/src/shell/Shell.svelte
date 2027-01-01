<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* Frame around every screen: status bar, navigation, banners and overlays. */
  import { tick, untrack } from "svelte";
  import { daemonUrl } from "$core/daemon";
  import { problemText, t } from "$core/i18n.svelte";
  import { pluginName } from "$core/plugins.svelte";
  import { route } from "$core/router.svelte";
  import { session } from "$core/session.svelte";
  import { Button, EmptyState, ErrorState, Icon, IconButton, Skeleton } from "$ui";
  import { watchAlerts } from "./alerts";
  import ClockBanner from "./ClockBanner.svelte";
  import Nav from "./Nav.svelte";
  import { closeInsecure, insecureSeen } from "./notices";
  import Prompts from "./Prompts.svelte";
  import { areaOf, FILLS, screen } from "./routes";
  import StatusBar from "./StatusBar.svelte";

  const area = $derived(areaOf(route.segments[0]));
  const plugin = $derived(area === "plugin" ? (route.segments[1] ?? "") : "");
  const title = $derived(area ? (pluginName(plugin) ?? t(`shell.area.${area}`)) : t("shell.notFound"));
  const fills = $derived(area !== null && FILLS.includes(area));
  const instance = $derived(session.info?.instance.name ?? "");
  let heading: HTMLHeadingElement | undefined = $state();
  const address = daemonUrl();
  let insecureClosed = $state(insecureSeen(address));
  let attempt = $state(0);
  let previous = untrack(() => route.path);

  function closeNotice(): void {
    insecureClosed = true;
    closeInsecure(address);
  }

  $effect(() => watchAlerts());
  $effect(() => {
    document.title = [title, instance, "Ferrosky"].filter(Boolean).join(" - ");
  });
  $effect(() => {
    const path = route.path;
    if (path === previous) return;
    previous = path;
    void tick().then(() => heading?.focus());
  });
</script>

<div class="shell">
  <a class="skip sr-only" href="#/" onclick={(e) => (e.preventDefault(), heading?.focus())}>{t("shell.skip")}</a>
  <div class="top">
    <StatusBar />
    {#if session.phase === "offline"}
      <div class="banner" role="alert">
        <Icon name="disconnect" />
        <p>{t("shell.offline")} {session.error ? problemText(session.error) : ""}</p>
        <Button onclick={() => void session.refresh()}>{t("shell.retry")}</Button>
      </div>
    {/if}
    {#if session.insecure && !insecureClosed}
      <div class="banner">
        <Icon name="alert" />
        <p>{t("shell.insecure")}</p>
        <IconButton icon="close" variant="ghost" label={t("shell.dismiss")} onclick={closeNotice} />
      </div>
    {/if}
    {#if session.phase === "online" && session.can("admin")}<ClockBanner />{/if}
    <Prompts />
  </div>
  <div class="side"><Nav current={area} /></div>
  <main class={{ fills }}>
    <h1 bind:this={heading} tabindex="-1" class={{ "sr-only": fills }}>{title}</h1>
    {#if area}
      {#key `${area} ${plugin} ${attempt}`}
        {#await screen(area)}
          <Skeleton label={t("shell.loading")} />
        {:then Screen}
          <Screen />
        {:catch}
          <ErrorState
            title={t("shell.loadFailed")}
            message={t("shell.loadFailedHint")}
            retryLabel={t("shell.reload")}
            onretry={() => location.reload()}
          />
        {/await}
      {/key}
    {:else}
      <EmptyState title={t("shell.notFound")} />
    {/if}
  </main>
</div>

<style>
  .shell {
    display: grid;
    grid-template:
      "top" auto
      "main" minmax(0, 1fr)
      "side" auto / minmax(0, 1fr);
    height: calc(100dvh - var(--safe-top));
    --toast-offset: 64px;
  }

  .top {
    grid-area: top;
    min-width: 0;
  }

  .side {
    grid-area: side;
    display: flex;
    flex-direction: column;
    min-height: 0;
  }

  main {
    grid-area: main;
    /* Hidden texts are placed absolutely; without this they stretch the page. */
    position: relative;
    min-width: 0;
    overflow: auto;
    padding: var(--space-3) var(--space-3) var(--space-5);
    display: flex;
    flex-direction: column;
    gap: var(--space-section);
  }

  main > :global(*) {
    flex-shrink: 0;
  }

  main.fills {
    overflow: hidden;
    padding: 0;
  }

  h1 {
    font-size: var(--text-display);
    letter-spacing: -0.025em;
  }

  @media (min-width: 1050px) and (min-height: 640px) {
    main:not(.fills) {
      padding: var(--space-4) var(--space-5) var(--space-5);
    }
  }

  .banner {
    display: flex;
    align-items: center;
    gap: var(--space-2);
    padding: var(--space-2) var(--space-3);
    background: var(--color-raised);
    border-bottom: var(--stroke-focus) dashed var(--color-warning);
  }

  .banner p {
    flex: 1;
    min-width: 0;
  }

  .skip:focus {
    position: fixed;
    z-index: 40;
    width: auto;
    height: auto;
    clip-path: none;
    padding: var(--space-2);
    background: var(--color-raised);
  }

  @media (min-width: 900px), (orientation: landscape) and (max-height: 500px) {
    .shell {
      grid-template:
        "side top" auto
        "side main" minmax(0, 1fr) / auto minmax(0, 1fr);
      --toast-offset: 0px;
    }

    .side :global(nav) {
      flex: 1;
    }
  }

  /* An open keyboard leaves a phone little room: the areas give theirs to the field in use. */
  @media (max-width: 899px) and (max-height: 620px) {
    .shell:has(:global(:is(input:not([type="checkbox"], [type="radio"], [type="range"]), textarea):focus)) .side :global(nav) {
      display: none;
    }
  }
</style>
