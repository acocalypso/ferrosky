<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* The Ferrosky instances in the local network; keeps looking while it is on the screen. */
  import { onMount } from "svelte";
  import { t } from "$core/i18n.svelte";
  import { allowLocalNetwork, findDaemons, type FoundDaemon } from "$core/native";
  import { Button, Card } from "$ui";

  let { onconnect }: { onconnect: (url: string) => void } = $props();

  let search = $state<"running" | "done" | "failed" | "denied">("running");
  let found = $state.raw<FoundDaemon[]>([]);

  let inFlight = false;
  let mounted = false;
  let retry: ReturnType<typeof setTimeout> | undefined;

  /** Repeated searches are quiet: a changing text would move what is below under the finger. */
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
</script>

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

<style>
  .daemon {
    display: flex;
    flex-direction: column;
    overflow-wrap: anywhere;
  }

  .found {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
    padding-top: var(--space-2);
  }
</style>
