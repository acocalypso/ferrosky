<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /*
   * Before the first answer of the daemon: whom the page tries to reach, and after ten seconds
   * what to check, and in the app the other instances of the network.
   */
  import { IN_APP, daemonUrl, setDaemonUrl } from "$core/daemon";
  import { problemText, t } from "$core/i18n.svelte";
  import { session } from "$core/session.svelte";
  import { Button, Card, Icon, Skeleton } from "$ui";
  import Brand from "./Brand.svelte";
  import Nearby from "./Nearby.svelte";

  /** `app` is only set by tests; whether this is the app is fixed when it is built. */
  let { app = IN_APP }: { app?: boolean } = $props();

  const address = daemonUrl();
  const name = session.lastName;
  let retrying = $state(false);

  async function retry(): Promise<void> {
    retrying = true;
    await session.refresh();
    retrying = false;
  }

  /** "Not reachable" is what this page explains anyway; another failure is worth its own words. */
  const cause = $derived(
    session.error && !["network", "request-timeout"].includes(session.error.reason ?? "") ? problemText(session.error) : null,
  );
</script>

<main>
  <Brand />
  {#if session.phase === "offline"}
    <Card>
      <div class="stack">
        <h1><Icon name="disconnect" size={28} /><span>{name ? t("shell.reach.silentNamed", { name }) : t("shell.reach.silent")}</span></h1>
        <p class="address">{address}</p>
        {#if cause}<p>{cause}</p>{/if}
        <ul>
          <li>{t("shell.reach.checkOn")}</li>
          <li>{t("shell.reach.checkNetwork")}</li>
          {#if app}<li>{t("shell.reach.checkAddress")}</li>{/if}
        </ul>
        <p class="muted" role="status">{t("shell.reach.keepsTrying")}</p>
        <Button variant="primary" block busy={retrying} onclick={() => void retry()}>{t("shell.retry")}</Button>
      </div>
    </Card>
    {#if app}
      <Nearby onconnect={setDaemonUrl} />
      <Button block onclick={() => setDaemonUrl(null)}>{t("shell.connect.addressTitle")}</Button>
    {/if}
  {:else}
    <Card>
      <div class="stack">
        <h1><span>{name ? t("shell.reach.tryingNamed", { name }) : t("shell.starting")}</span></h1>
        <p class="address">{address}</p>
        <Skeleton label={t("shell.starting")} />
      </div>
    </Card>
    {#if app}<Button block onclick={() => setDaemonUrl(null)}>{t("shell.reach.other")}</Button>{/if}
  {/if}
</main>

<style>
  main {
    display: flex;
    flex-direction: column;
    gap: var(--space-section);
    max-width: 28rem;
    margin: min(6dvh, 4rem) auto;
    padding: var(--space-4) var(--space-3) var(--space-6);
    overflow-wrap: anywhere;
  }

  .stack {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
  }

  h1 {
    display: flex;
    gap: var(--space-2);
    align-items: center;
    font-size: var(--text-section);
  }

  ul {
    padding-left: var(--space-5);
    list-style: disc;
  }

  .address,
  .muted {
    color: var(--color-ink-muted);
  }
</style>
