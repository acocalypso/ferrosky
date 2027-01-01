<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* Alpaca servers that the search does not find, entered where the device is missing. */
  import { api, unwrap } from "$core/api";
  import { problemText, t } from "$core/i18n.svelte";
  import { resource } from "$core/resource.svelte";
  import { session } from "$core/session.svelte";
  import { Button, ErrorState, TextInput } from "$ui";
  import { alpacaAddress, validNumber } from "./alpaca";
  import type { Kind } from "./kinds";
  import { blocked } from "./live.svelte";

  interface Props {
    kind: Kind;
    /** The servers changed: their devices have to be searched for. */
    onchanged: () => Promise<void>;
  }
  let { kind, onchanged }: Props = $props();

  const hosts = resource((signal) => unwrap(api.GET("/devices/alpaca/hosts", { signal })), {
    topics: ["profile.activated", "settings.changed"],
  });
  const urls = $derived(hosts.data?.urls ?? []);

  let open = $state(false);
  let server = $state("");
  let number = $state("");
  let busy = $state(false);
  let problem = $state("");
  const address = $derived(alpacaAddress(server, kind, number));
  const reason = $derived(blocked() ?? (session.can("admin") ? undefined : t("equipment.setupNeedAdmin")));
  const because = (text: string | undefined) => (text ? { disabledReason: text } : {});
  const incomplete = $derived(
    address ? undefined : t(validNumber(number) ? "equipment.alpacaExample" : "equipment.invalidNumber"),
  );

  async function save(next: string[]) {
    if (!hosts.data || busy) return;
    busy = true;
    problem = "";
    try {
      await unwrap(api.PUT("/devices/alpaca/hosts", { body: { ...hosts.data, urls: next } }));
      server = "";
      number = "";
      await hosts.reload();
      await onchanged();
    } catch (error) {
      problem = problemText(error);
    } finally {
      busy = false;
    }
  }

  function add(event: SubmitEvent) {
    event.preventDefault();
    if (address && !reason) void save([...urls.filter((url) => url !== address), address]);
  }
</script>

<details bind:open>
  <summary>{t("equipment.alpacaNotFound")}</summary>
  {#if open && hosts.data}
    <form onsubmit={add}>
      {#each urls as url (url)}
        <div class="row">
          <span>{url}</span>
          <Button variant="ghost" aria-label={t("equipment.removeNamed", { name: url })} {busy} {...because(reason)} onclick={() => void save(urls.filter((it) => it !== url))}>{t("equipment.remove")}</Button>
        </div>
      {/each}
      <TextInput label={t("equipment.alpacaAddress")} help={t("equipment.alpacaExample")} inputmode="url" bind:value={server} {...because(reason)} />
      <TextInput label={t("equipment.alpacaNumber")} help={t("equipment.alpacaNumberHelp")} inputmode="numeric" bind:value={number} {...validNumber(number) ? {} : { error: t("equipment.invalidNumber") }} {...because(reason)} />
      {#if problem}<p class="problem" role="alert">{problem}</p>{/if}
      <Button type="submit" block {busy} {...because(reason ?? incomplete)}>{t("equipment.alpacaAdd")}</Button>
    </form>
  {:else if open && hosts.error}
    <ErrorState title={t("equipment.loadFailed")} message={problemText(hosts.error)} retryLabel={t("equipment.retry")} onretry={() => void hosts.reload()} />
  {/if}
</details>

<style>
  /* On a phone the text needs two lines: the arrow stays beside it. */
  summary {
    flex-wrap: nowrap;
  }
  form {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
    padding: var(--space-2) 0 var(--space-4);
  }
  .row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-2);
  }
  .row span {
    min-width: 0;
    overflow-wrap: anywhere;
  }
  p {
    margin: 0;
  }
  .problem {
    color: var(--color-danger);
  }
</style>
