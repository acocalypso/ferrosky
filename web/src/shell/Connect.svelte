<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import { onMount } from "svelte";
  /* First page of the mobile app: which daemon to use. */
  import { parseAddress } from "$core/daemon";
  import { quietLook } from "$core/appUpdate";
  import { t } from "$core/i18n.svelte";
  import { allowLocalNetwork, findDaemons, type FoundDaemon } from "$core/native";
  import { Button, Card, Icon, TextInput } from "$ui";
  import Brand from "./Brand.svelte";
  import Settings from "./Settings.svelte";

  interface Props {
    onconnect: (url: string) => void;
  }
  let { onconnect }: Props = $props();

  let address = $state("");
  let invalid = $state(false);
  let search = $state<"running" | "done" | "failed" | "denied">("running");
  let found = $state.raw<FoundDaemon[]>([]);

  /* The app can be older than the daemon it looks for, so its update must not need a connection. */
  let updatable = $state(false);
  onMount(() => {
    const controller = new AbortController();
    quietLook(controller.signal).then(
      (version) => (updatable = version !== null),
      // No internet at the telescope is nothing special.
      () => {},
    );
    return () => controller.abort();
  });

  let inFlight = false;
  let mounted = false;
  let retry: ReturnType<typeof setTimeout> | undefined;

  /** Repeated searches are quiet: a changing text would move the address field under the finger. */
  async function look(quiet = false) {
    if (!mounted || document.hidden) return;
    if (!quiet) search = "running";
    if (inFlight) return;
    clearTimeout(retry);
    inFlight = true;
    try {
      if (!(await allowLocalNetwork())) {
        search = "denied";
        return;
      }
      found = await findDaemons();
      search = "done";
    } catch {
      search = "failed";
    } finally {
      inFlight = false;
      if (mounted && !document.hidden && search !== "denied") {
        retry = setTimeout(() => void look(true), found.length ? 30000 : 4000);
      }
    }
  }
  onMount(() => {
    mounted = true;
    const resume = () => {
      clearTimeout(retry);
      if (!document.hidden && search !== "denied") void look(true);
    };
    document.addEventListener("visibilitychange", resume);
    void look();
    return () => {
      mounted = false;
      clearTimeout(retry);
      document.removeEventListener("visibilitychange", resume);
    };
  });

  function submit(event: SubmitEvent) {
    event.preventDefault();
    try {
      const url = parseAddress(address);
      invalid = false;
      onconnect(url);
    } catch {
      invalid = true;
    }
  }
</script>

<main class="connect">
  <Brand />
  <h1>{t("shell.connect.title")}</h1>
  {#if invalid}<p class="note" role="alert"><Icon name="alert" /><span>{t("shell.connect.invalid")}</span></p>{/if}
  <Card title={t("shell.connect.foundTitle")}>
    <div class="found">
      {#each found as daemon (daemon.url)}
        <Button block onclick={() => onconnect(daemon.url)}>
          <span class="daemon"><strong>{daemon.name}</strong><span>{daemon.url}</span></span>
        </Button>
      {/each}
      {#if search === "failed" || search === "denied" || found.length === 0}
        <p role="status">{t(`shell.connect.search.${search}`)}</p>
      {/if}
      <Button busy={search === "running"} onclick={() => void look()}>{t("shell.connect.searchAgain")}</Button>
    </div>
  </Card>
  <Card title={t("shell.connect.addressTitle")}>
    <form onsubmit={submit}>
      <TextInput label={t("shell.connect.address")} help={t("shell.connect.addressHelp")} bind:value={address} name="address" />
      <Button type="submit" variant="primary" block>{t("shell.connect.open")}</Button>
    </form>
  </Card>
  {#if updatable}
    {#await import("../screens/system/AppUpdate.svelte") then { default: AppUpdate }}<AppUpdate />{/await}
  {/if}
  <details>
    <summary>{t("shell.settings")}</summary>
    <div class="settings"><Settings connection={false} /></div>
  </details>
</main>

<style>
  .connect {
    display: flex;
    flex-direction: column;
    gap: var(--space-section);
    max-width: 28rem;
    margin: min(6dvh, 4rem) auto;
    padding: var(--space-4) var(--space-3) var(--space-6);
  }

  .note {
    display: flex;
    gap: var(--space-2);
    padding: var(--space-2) var(--space-3);
    border: var(--stroke-emphasis) dashed var(--color-warning);
    border-radius: var(--radius-card);
  }

  .daemon {
    display: flex;
    flex-direction: column;
    overflow-wrap: anywhere;
  }

  .found,
  form,
  .settings {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
    padding-top: var(--space-2);
  }
</style>
