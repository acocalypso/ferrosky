<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import { onMount } from "svelte";
  /* First page of the mobile app: which daemon to use. */
  import { parseAddress } from "$core/daemon";
  import { quietLook } from "$core/appUpdate";
  import { t } from "$core/i18n.svelte";
  import { Button, Card, Icon, TextInput } from "$ui";
  import Brand from "./Brand.svelte";
  import Nearby from "./Nearby.svelte";
  import Settings from "./Settings.svelte";

  interface Props {
    onconnect: (url: string) => void;
  }
  let { onconnect }: Props = $props();

  let address = $state("");
  let invalid = $state(false);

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
  <Nearby {onconnect} />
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

  form,
  .settings {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
    padding-top: var(--space-2);
  }
</style>
