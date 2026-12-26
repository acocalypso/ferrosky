<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* Stored sequences and templates; loading one replaces the sequence on the daemon. */
  import { api, unwrap, type Schemas } from "$core/api";
  import { problemText, t } from "$core/i18n.svelte";
  import { resource } from "$core/resource.svelte";
  import { session } from "$core/session.svelte";
  import { Button, Card, confirm, EmptyState, ErrorState, Skeleton, TextInput } from "$ui";
  import type { Live } from "./live.svelte";

  let { live, onloaded }: { live: Live; onloaded: () => void } = $props();

  const saved = resource((signal) => unwrap(api.GET("/sequences", { signal })));
  const templates = resource((signal) => unwrap(api.GET("/sequences/templates", { signal })));

  const BUILT_IN: Record<string, string> = {
    "Single target, LRGB, park at end": "sequence.template.lrgb",
    "Narrowband SHO with autofocus and flip": "sequence.template.sho",
    "Calibration flats and darks at end": "sequence.template.calibration",
  };

  let search = $state("");
  let loadingId = $state<string | null>(null);

  const title = (entry: Schemas["StoredEntry"]) => {
    const key = entry.builtIn ? BUILT_IN[entry.name] : undefined;
    return key ? t(key) : entry.name;
  };
  const matching = (entries: Schemas["StoredEntry"][]) =>
    entries.filter((entry) => title(entry).toLowerCase().includes(search.trim().toLowerCase()));

  const blocked = $derived(
    !session.can("control")
      ? t("sequence.needsControl")
      : session.phase !== "online"
        ? t("sequence.offline")
        : live.running
          ? t("sequence.library.running")
          : undefined,
  );

  async function load(entry: Schemas["StoredEntry"]): Promise<void> {
    const yes = await confirm({
      title: t("sequence.library.replaceTitle"),
      message: t("sequence.library.replace", { name: title(entry) }),
      confirmLabel: t("sequence.library.load"),
      cancelLabel: t("sequence.cancel"),
      closeLabel: t("sequence.close"),
    });
    if (!yes) return;
    loadingId = entry.id;
    if (await live.load(entry.id)) onloaded();
    loadingId = null;
  }
</script>

<div class="library">
  {#if (saved.data?.length ?? 0) + (templates.data?.length ?? 0) > 8}
    <TextInput label={t("sequence.library.search")} type="search" bind:value={search} />
  {/if}
  {#each [{ key: "saved", list: saved }, { key: "templates", list: templates }] as group (group.key)}
    <Card title={t(`sequence.library.${group.key}`)}>
      {#if group.list.data}
        {const entries = $derived(matching(group.list.data))}
        {#if entries.length === 0}
          <EmptyState title={t(search ? "sequence.library.noMatch" : "sequence.library.none")} />
        {/if}
        <ul>
          {#each entries as entry (entry.id)}
            <li>
              <span>{title(entry)}</span>
              <Button
                busy={loadingId === entry.id}
                disabledReason={blocked}
                aria-label={`${t("sequence.library.load")}: ${title(entry)}`}
                onclick={() => void load(entry)}
              >
                {t("sequence.library.load")}
              </Button>
            </li>
          {/each}
        </ul>
      {:else if group.list.error}
        <ErrorState title={t("sequence.loadFailed")} message={problemText(group.list.error)} retryLabel={t("sequence.retry")} onretry={() => void group.list.reload()} />
      {:else}
        <Skeleton label={t("sequence.loading")} lines={3} />
      {/if}
    </Card>
  {/each}
  <p class="muted">{t("sequence.desktopOnly")}</p>
</div>

<style>
  .library {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(min(100%, 20rem), 1fr));
    gap: var(--space-section);
    align-items: start;
  }

  .library > :global(.field),
  .muted {
    grid-column: 1 / -1;
  }

  ul {
    list-style: none;
  }

  li {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-3);
    padding: var(--space-2) 0;
    border-bottom: var(--stroke-line) solid var(--color-line-subtle);
  }

  li > :global(:last-child) {
    flex: none;
    white-space: nowrap;
  }

  li > span {
    flex: 1;
    min-width: 0;
    overflow-wrap: anywhere;
  }

  .muted {
    color: var(--color-ink-muted);
  }
</style>
