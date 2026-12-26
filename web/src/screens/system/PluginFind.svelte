<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* The catalogue, and a package from a file. */
  import { api, unwrap } from "$core/api";
  import { formatDateTime } from "$core/format";
  import { problemText, t } from "$core/i18n.svelte";
  import { Button, Card, TextInput } from "$ui";
  import { blocked } from "./common";
  import Load from "./Load.svelte";
  import PluginProgress from "./PluginProgress.svelte";
  import { matches, newest, sortFiles, type PluginStore } from "./plugin-store.svelte";

  let { store }: { store: PluginStore } = $props();

  let search = $state("");
  let refreshing = $state(false);
  let refreshError = $state("");
  let picker: HTMLInputElement | undefined = $state();
  let files = $state.raw<File[]>([]);
  let key = $state("");

  const offers = $derived(
    (store.catalogue.data?.entries ?? []).filter((entry) => !entry.installed && matches(entry, search)),
  );
  const chosen = $derived(sortFiles(files));
  const busy = $derived(store.working === null ? undefined : t("system.plugins.busy"));

  async function refresh(): Promise<void> {
    refreshing = true;
    refreshError = "";
    try {
      await unwrap(api.GET("/plugins/catalog", { params: { query: { refresh: true } } }));
      await store.catalogue.reload();
    } catch (error) {
      refreshError = problemText(error);
    } finally {
      refreshing = false;
    }
  }

  async function installFile(): Promise<void> {
    if (!chosen.archive || !chosen.signature) return;
    if (await store.installFile(chosen.archive, chosen.signature, key.trim())) {
      files = [];
      key = "";
    }
  }
</script>

<Card title={t("system.plugins.find")} level={3}>
  <Load res={store.catalogue}>
    {#snippet children(catalogue)}
      {#if !catalogue.url}
        <p class="muted">{t("system.plugins.noCatalogue")}</p>
      {:else}
        <p class="muted">{t("system.plugins.findIntro")}</p>
        <div class="actions">
          <Button busy={refreshing} disabledReason={blocked("control")} onclick={() => void refresh()}>
            {t("system.plugins.refresh")}
          </Button>
          {#if catalogue.generatedAt}
            <span class="muted">{t("system.plugins.listOf", { day: formatDateTime(catalogue.generatedAt) })}</span>
          {/if}
        </div>
        {#if refreshError}<p class="problem" role="alert">{refreshError}</p>{/if}
        {#if catalogue.cached}
          <TextInput type="search" label={t("system.plugins.search")} bind:value={search} />
          {#each offers as entry (entry.id)}
            {const release = $derived(newest(entry))}
            <section>
              <h4>{entry.id}</h4>
              <p>{entry.description}</p>
              <p class="muted">
                {t("system.plugins.byAndOrigin", {
                  author: entry.owner,
                  origin: t(`system.plugins.origin.${entry.trust}`),
                })}
              </p>
              <p><a href={entry.repository} target="_blank" rel="noreferrer">{t("system.plugins.homepage")}</a></p>
              {#if release}
                {const label = $derived(t("system.plugins.installVersion", { version: release.version }))}
                <Button
                  aria-label={t("system.plugins.buttonOf", { action: label, plugin: entry.id })}
                  disabledReason={blocked("admin") ?? busy}
                  onclick={() => void store.install(entry.id)}
                >
                  {label}
                </Button>
              {:else}
                <p>{t("system.plugins.notCompatible")}</p>
              {/if}
              <PluginProgress {store} id={entry.id} />
            </section>
          {:else}
            <p class="muted">{t(search.trim() ? "system.plugins.nothingFound" : "system.plugins.nothingNew")}</p>
          {/each}
        {/if}
      {/if}
    {/snippet}
  </Load>
</Card>

<Card title={t("system.plugins.fromFile")} level={3}>
  <p class="muted">{t("system.plugins.fromFileIntro")}</p>
  <input
    bind:this={picker}
    type="file"
    multiple
    hidden
    accept=".zip,.gz,.tgz,.minisig"
    aria-label={t("system.plugins.chooseFiles")}
    onchange={(event) => (files = [...(event.currentTarget.files ?? [])])}
  />
  <Button disabledReason={blocked("admin") ?? busy} onclick={() => picker?.click()}>
    {t("system.plugins.chooseFiles")}
  </Button>
  {#if files.length > 0}
    <p>{files.map((file) => file.name).join(", ")}</p>
    {#if chosen.archive && chosen.signature}
      <TextInput label={t("system.plugins.key")} help={t("system.plugins.keyHelp")} bind:value={key} />
      <p>{t("system.plugins.unlistedWarning")}</p>
      <Button
        variant="primary"
        busy={store.working === "upload"}
        disabledReason={blocked("admin") ?? busy}
        onclick={() => void installFile()}
      >
        {t("system.plugins.install")}
      </Button>
    {:else}
      <p class="problem">{t(chosen.archive ? "system.plugins.noSignature" : "system.plugins.noPackage")}</p>
    {/if}
  {/if}
  <PluginProgress {store} id="upload" />
</Card>

<style>
  section {
    display: grid;
    gap: var(--space-2);
    justify-items: start;
    padding-top: var(--space-3);
    border-top: var(--stroke-line) solid var(--color-line);
  }

  h4,
  p {
    margin: 0;
    overflow-wrap: anywhere;
  }

  .actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-2);
  }

  .muted {
    color: var(--color-ink-muted);
  }

  .problem {
    color: var(--color-danger);
  }
</style>
