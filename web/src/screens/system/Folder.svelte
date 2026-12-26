<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import { api, unwrap, type Schemas } from "$core/api";
  import { formatBytes, formatDateTime } from "$core/format";
  import { t } from "$core/i18n.svelte";
  import { resource } from "$core/resource.svelte";
  import { route } from "$core/router.svelte";
  import { Button, EmptyState } from "$ui";
  import { fail } from "./common";
  import Load from "./Load.svelte";
  import Preview from "./Preview.svelte";
  import { filesRoute, joinPath } from "./logic";

  let { root, path }: { root: string; path: string } = $props();

  const page = (after: string | undefined, signal?: AbortSignal) =>
    unwrap(
      api.GET("/files/{root}/list", {
        params: { path: { root }, query: { ...(path ? { path } : {}), ...(after ? { after } : {}), limit: 200 } },
        ...(signal ? { signal } : {}),
      }),
    );
  const first = resource((signal) => page(undefined, signal));

  let more = $state.raw<Schemas["FileEntry"][]>([]);
  let cursor = $state<string | null>();
  let loading = $state(false);
  const next = $derived(cursor === undefined ? first.data?.nextAfter : cursor);
  const entries = $derived([...(first.data?.entries ?? []), ...more]);

  async function loadMore() {
    if (!next) return;
    loading = true;
    try {
      const answer = await page(next);
      more = [...more, ...answer.entries];
      cursor = answer.nextAfter ?? null;
    } catch (error) {
      fail(error);
    } finally {
      loading = false;
    }
  }

  const selected = $derived(route.query.get("file"));
  const file = $derived(entries.find((e) => !e.directory && e.name === selected));
  const parts = $derived(path.split("/").filter(Boolean));
</script>

<nav aria-label={t("system.files.path")}>
  <a href="#/system/files">{t("system.part.files")}</a>
  <a href="#{filesRoute(root, '')}">{root}</a>
  {#each parts as part, index (index)}
    <a href="#{filesRoute(root, parts.slice(0, index + 1).join('/'))}">{part}</a>
  {/each}
</nav>

<div class={["layout", selected !== null && "open"]}>
  <div class="list">
    <Load res={first}>
      {#snippet children()}
        {#if entries.length === 0}
          <EmptyState icon="image" title={t("system.files.empty")} />
        {:else}
          <ul>
            {#each entries as entry (entry.name)}
              <li>
                <a
                  href="#{entry.directory ? filesRoute(root, joinPath(path, entry.name)) : filesRoute(root, path, entry.name)}"
                  aria-current={!entry.directory && entry.name === selected ? "true" : undefined}
                >
                  <span class="name">{entry.name}{entry.directory ? "/" : ""}</span>
                  <span class="meta">
                    {entry.directory ? t("system.files.folder") : formatBytes(entry.sizeBytes)}, {formatDateTime(entry.modifiedAt)}
                  </span>
                </a>
              </li>
            {/each}
          </ul>
          {#if next}<Button busy={loading} onclick={() => void loadMore()}>{t("system.more")}</Button>{/if}
        {/if}
      {/snippet}
    </Load>
  </div>
  {#if selected !== null}
    <div class="detail">
      {#key selected}
        <Preview {root} file={joinPath(path, selected)} name={selected} size={file?.sizeBytes} />
      {/key}
    </div>
  {/if}
</div>

<style>
  nav {
    display: flex;
    flex-wrap: wrap;
    gap: 0 var(--space-3);
  }

  nav a {
    display: inline-flex;
    align-items: center;
    min-width: var(--hit-min);
    min-height: var(--hit-min);
    overflow-wrap: anywhere;
  }

  nav a:not(:last-child)::after {
    content: "/";
    margin-left: var(--space-3);
    color: var(--color-ink-muted);
  }

  .layout {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: var(--space-section);
    align-items: start;
  }

  /* On a phone the chosen file comes first, on a wide screen beside the list. */
  .detail {
    order: -1;
    min-width: 0;
  }

  @media (min-width: 900px) {
    .layout.open {
      grid-template-columns: minmax(0, 1fr) minmax(0, 1.4fr);
    }

    .detail {
      order: 0;
      position: sticky;
      top: 0;
    }
  }

  ul {
    list-style: none;
  }

  li a {
    display: flex;
    flex-direction: column;
    justify-content: center;
    min-height: var(--control-height);
    padding: var(--space-2);
    border-bottom: var(--stroke-line) solid var(--color-line-subtle);
    color: var(--color-ink);
    text-decoration: none;
    overflow-wrap: anywhere;
  }

  li a[aria-current] {
    border: var(--stroke-emphasis) solid var(--color-accent);
  }

  .meta {
    color: var(--color-ink-muted);
    font-size: var(--text-caption);
  }
</style>
