<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import { onMount } from "svelte";
  /* First page of the mobile app: which daemon to use. */
  import { parseAddress } from "$core/daemon";
  import { t } from "$core/i18n.svelte";
  import { allowLocalNetwork, findDaemons, type FoundDaemon } from "$core/native";
  import { Button, Card, Icon, TextInput } from "$ui";
  import Brand from "./Brand.svelte";
  import Settings from "./Settings.svelte";

  interface Props {
    onconnect: (url: string, pairLink: string | null) => void;
  }
  let { onconnect }: Props = $props();

  let address = $state("");
  let invalid = $state(false);
  let search = $state<"running" | "done" | "failed" | "denied">("running");
  let found = $state.raw<FoundDaemon[]>([]);

  async function look() {
    search = "running";
    try {
      if (!(await allowLocalNetwork())) {
        search = "denied";
        return;
      }
      found = await findDaemons();
      search = "done";
    } catch {
      search = "failed";
    }
  }
  onMount(() => void look());

  function submit(event: SubmitEvent) {
    event.preventDefault();
    try {
      const { url, pair } = parseAddress(address);
      invalid = false;
      onconnect(url, pair);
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
        <Button block onclick={() => onconnect(daemon.url, null)}>
          <span class="daemon"><strong>{daemon.name}</strong><span>{daemon.url}</span></span>
        </Button>
      {/each}
      {#if search !== "done" || found.length === 0}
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
