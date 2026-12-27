<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* One page of profile settings, the same as in the desktop app. Changes are saved at once. */
  import { problemText, t } from "$core/i18n.svelte";
  import { session } from "$core/session.svelte";
  import { Button, ErrorState, Skeleton } from "$ui";
  import { profileSettings } from "./profile.svelte";
  import SettingRow from "./SettingRow.svelte";
  import { visible, type CameraCaps, type Page, type Section } from "./sheets";

  let { page, camera }: { page: Page; camera?: CameraCaps | undefined } = $props();

  const profile = profileSettings();
  const readOnly = $derived(!session.can("admin"));
  const settings = $derived(profile.settings);
  const main = $derived(visible(page.main, settings, camera));
  const more = $derived(visible(page.more, settings, camera));
</script>

{#snippet sections(list: Section[])}
  {#each list as section (section.rows[0])}
    <div class="section">
      {#if section.title}<h4>{t(section.title)}</h4>{/if}
      {#each section.rows as pointer (pointer)}
        <SettingRow {pointer} {profile} {settings} {camera} disabled={readOnly} />
      {/each}
    </div>
  {/each}
{/snippet}

{#if profile.resource.data}
  <div class="sheet">
    {#if readOnly}<p class="note">{t("system.settings.readOnly")}</p>{/if}
    {@render sections(main)}
    {#if more.length > 0}
      {#if main.length === 0}
        {@render sections(more)}
      {:else}
        <details>
          <summary>{t("profile.more")}</summary>
          <div class="sheet">{@render sections(more)}</div>
        </details>
      {/if}
    {/if}
    {#if !readOnly}
      <div class="foot">
        <small>{t("profile.saved-at-once")}</small>
        {#if profile.canUndo}<Button variant="ghost" onclick={profile.undo}>{t("profile.undo")}</Button>{/if}
      </div>
    {/if}
  </div>
{:else if profile.resource.error}
  <ErrorState
    title={t("system.failed")}
    message={problemText(profile.resource.error)}
    retryLabel={t("system.retry")}
    busy={profile.resource.loading}
    onretry={() => void profile.resource.reload()}
  />
{:else}
  <Skeleton label={t("system.loading")} lines={4} />
{/if}

<style>
  .sheet,
  .section {
    display: flex;
    flex-direction: column;
    gap: var(--space-stack);
    min-width: 0;
  }

  details > .sheet {
    padding-top: var(--space-2);
  }

  h4 {
    margin-top: var(--space-2);
  }

  .note {
    font-weight: var(--weight-strong);
  }

  .foot {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 0 var(--space-3);
    min-height: var(--hit-min);
    color: var(--color-ink-muted);
  }
</style>
