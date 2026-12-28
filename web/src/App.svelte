<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import { onMount } from "svelte";
  import { t } from "$core/i18n.svelte";
  import { daemonUrl, hasDaemon, IN_APP, onDaemonChange, setDaemonUrl } from "$core/daemon";
  import { route } from "$core/router.svelte";
  import { session } from "$core/session.svelte";
  import { Button, EmptyState, Toaster } from "$ui";
  import Connect from "./shell/Connect.svelte";
  import Login from "./shell/Login.svelte";
  import Reach from "./shell/Reach.svelte";
  import Shell from "./shell/Shell.svelte";
  import "./shell/theme.svelte";

  /* The component gallery exists only in development builds. */
  const gallery = import.meta.env.DEV ? () => import("./dev/Gallery.svelte") : null;
  const inGallery = $derived(gallery !== null && route.path === "/dev/gallery");

  let connected = $state(hasDaemon());
  let daemon = $state(daemonUrl());
  onMount(() =>
    onDaemonChange(() => {
      connected = hasDaemon();
      daemon = daemonUrl();
    }),
  );

  const refused = $derived(session.phase === "offline" && session.error?.status === 403);
  const tooNew = $derived(Number(session.info?.apiVersion.split(".")[0] ?? 1) > 1);
</script>

{#snippet otherDaemon()}
  {#if IN_APP}<Button onclick={() => setDaemonUrl(null)}>{t("shell.connect.other")}</Button>{/if}
{/snippet}

{#if inGallery && gallery}
  {#await gallery() then module}
    <module.default />
  {/await}
{:else}
  {#if !connected}
    <Connect onconnect={setDaemonUrl} />
  {:else if session.phase === "needsLogin"}
    <Login />
  {:else if refused}
    <main class="full">
      <EmptyState icon="alert" title={t("shell.refused")} message={t("shell.refusedHint")}>
        {#snippet action()}<Button onclick={() => void session.refresh()}>{t("shell.retry")}</Button>{@render otherDaemon()}{/snippet}
      </EmptyState>
    </main>
  {:else if tooNew}
    <main class="full">
      <EmptyState icon="alert" title={t("shell.tooNew")} message={t("shell.tooNewHint", { version: session.info?.apiVersion ?? "" })}>
        {#snippet action()}<Button onclick={() => location.reload()}>{t("shell.reload")}</Button>{/snippet}
      </EmptyState>
    </main>
  {:else if session.info}
    <Shell />
  {:else}
    {#key daemon}<Reach />{/key}
  {/if}
  <Toaster label={t("shell.messages")} dismissLabel={t("shell.dismiss")} />
{/if}

<style>
  .full {
    max-width: 30rem;
    margin: 0 auto;
    padding: var(--space-6) var(--space-4);
  }
</style>
