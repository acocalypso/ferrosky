<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts" generics="T">
  /* Loading, missing, refused and failed states of one resource; old data stays visible. */
  import type { Snippet } from "svelte";
  import { problemText, t } from "$core/i18n.svelte";
  import type { Resource } from "$core/resource.svelte";
  import { EmptyState, ErrorState, Skeleton } from "$ui";
  import { missingRoute } from "./logic";

  let { res, children }: { res: Resource<T>; children: Snippet<[T]> } = $props();
</script>

{#if res.data !== undefined}
  {#if res.error}<p class="stale" role="status">{t("system.stale")} {problemText(res.error)}</p>{/if}
  {@render children(res.data)}
{:else if missingRoute(res.error)}
  <EmptyState icon="info" title={t("system.missing")} message={t("system.missingHint")} />
{:else if res.error}
  <ErrorState
    title={t("system.failed")}
    message={problemText(res.error)}
    retryLabel={t("system.retry")}
    busy={res.loading}
    onretry={() => void res.reload()}
  />
{:else}
  <Skeleton label={t("system.loading")} lines={3} />
{/if}

<style>
  .stale {
    color: var(--color-warning);
    overflow-wrap: anywhere;
  }
</style>
