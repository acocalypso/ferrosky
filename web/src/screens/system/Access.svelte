<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* Who may use this daemon. */
  import { t } from "$core/i18n.svelte";
  import { session } from "$core/session.svelte";
  import { EmptyState } from "$ui";
  import Servers from "./Servers.svelte";
  import Tokens from "./Tokens.svelte";
</script>

<p>{t("system.access.yours", { scope: t(`system.scope.${session.scope ?? "read"}`) })}</p>
{#if session.can("admin")}
  <Tokens />
  <Servers />
{:else}
  <EmptyState icon="info" title={t("system.access.adminTitle")} message={t("system.access.adminHint")} />
{/if}
