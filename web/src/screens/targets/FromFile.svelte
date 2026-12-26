<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* Take position and camera angle over from a picture: from this device or from the daemon. */
  import { api, unwrap, type Schemas } from "$core/api";
  import { formatBytes } from "$core/format";
  import { problemText, t } from "$core/i18n.svelte";
  import { Button, List, ProgressBar, Skeleton } from "$ui";
  import { isPicture } from "./logic";
  import { taken } from "./taken.svelte";

  let { disabledReason }: { disabledReason: string | undefined } = $props();

  let picker = $state<HTMLInputElement>();
  let open = $state(false);
  let root = $state<string | null>(null);
  let path = $state("");
  let entries = $state.raw<Schemas["FileEntry"][]>([]);
  let next = $state<string | null>(null);
  let loading = $state(false);
  let failure = $state("");
  let controller: AbortController | null = null;

  const folder = (name: string): Schemas["FileEntry"] => ({ name, directory: true, sizeBytes: null, modifiedAt: null }) as Schemas["FileEntry"];

  /** List a folder, or the file roots without one; `after` continues the list. */
  async function show(at: string | null, below: string, after?: string) {
    controller?.abort();
    const mine = (controller = new AbortController());
    loading = true;
    failure = "";
    if (!after) entries = [];
    next = null;
    root = at;
    path = below;
    try {
      if (at === null) {
        entries = (await unwrap(api.GET("/files", { signal: mine.signal }))).roots.map(folder);
        // One root needs no choice.
        if (entries.length === 1) return void show(entries[0]!.name, "");
      } else {
        const page = await unwrap(
          api.GET("/files/{root}/list", {
            params: { path: { root: at }, query: { ...(below ? { path: below } : {}), ...(after ? { after } : {}), limit: 200 } },
            signal: mine.signal,
          }),
        );
        entries = [...entries, ...page.entries.filter((e) => e.directory || isPicture(e.name))];
        next = page.nextAfter ?? null;
      }
    } catch (error) {
      if (!mine.signal.aborted) failure = problemText(error);
    } finally {
      if (mine === controller) loading = false;
    }
  }
  $effect(() => () => controller?.abort());

  function choose(entry: Schemas["FileEntry"]) {
    const at = path ? `${path}/${entry.name}` : entry.name;
    if (root === null) void show(entry.name, "");
    else if (entry.directory) void show(root, at);
    else if (!disabledReason) taken.fromRoot(root, at);
  }

  function send(input: HTMLInputElement) {
    const file = input.files?.[0];
    input.value = "";
    if (!file) return;
    failure = isPicture(file.name) ? "" : t("core.error.framing-file-not-fits");
    if (!failure) taken.fromUpload(file);
  }

  const off = $derived(disabledReason ? { disabledReason } : {});
</script>

<div class="from">
  <p class="note">{t("targets.file.help")}</p>
  {#if taken.run?.running}
    <ProgressBar label={taken.sending ? t("targets.file.sending") : t("targets.file.solving")} />
    <Button icon="stop" onclick={taken.cancel}>{t("targets.cancel")}</Button>
  {:else}
    <input bind:this={picker} type="file" hidden accept=".fits,.fit,.fts,.fz,.xisf" aria-label={t("targets.file.upload")} onchange={(event) => send(event.currentTarget)} />
    <div class="actions">
      <Button {...off} onclick={() => picker?.click()}>{t("targets.file.upload")}</Button>
      <Button
        {...off}
        onclick={() => {
          open = !open;
          if (open) void show(null, "");
        }}>{t(open ? "targets.file.closeBrowse" : "targets.file.browse")}</Button>
    </div>
    {#if disabledReason}<p class="note">{disabledReason}</p>{/if}
    {#if open}
      {#if root !== null}
        <p class="note">{path ? `${root}/${path}` : root}</p>
        {#if path}<Button icon="chevron-left" onclick={() => void show(root, path.split("/").slice(0, -1).join("/"))}>{t("targets.file.up")}</Button>{/if}
      {/if}
      <div class="files">
        <List label={t("targets.file.browse")} items={entries} key={(e) => e.name} onselect={choose}>
          {#snippet row(entry)}
            <span class="name">{entry.name}{entry.directory ? "/" : ""}</span>
            {#if !entry.directory}<span class="note">{formatBytes(entry.sizeBytes)}</span>{/if}
          {/snippet}
          {#snippet empty()}{#if !loading && !failure}<p>{t("targets.file.none")}</p>{/if}{/snippet}
        </List>
      </div>
      {#if loading}<Skeleton label={t("targets.loading")} lines={2} />{/if}
      {#if next}<Button onclick={() => void show(root, path, next ?? undefined)}>{t("targets.file.more")}</Button>{/if}
    {/if}
  {/if}
  {#if failure || taken.failure}<p role="alert">{failure || taken.failure}</p>{/if}
</div>

<style>
  .from {
    display: flex;
    flex-direction: column;
    gap: var(--space-2);
    min-width: 0;
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-2);
  }
  .actions > :global(.fs-btn) {
    flex: 1 1 12rem;
  }
  .files {
    max-height: 20rem;
    overflow-y: auto;
  }
  .name {
    display: block;
    font-weight: var(--weight-strong);
  }
  .note {
    font-size: var(--text-caption);
    color: var(--color-ink-muted);
  }
  p,
  .name {
    overflow-wrap: anywhere;
  }
</style>
