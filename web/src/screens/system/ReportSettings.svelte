<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* How night reports are written. Every change is saved at once. */
  import { api, ApiProblem, unwrap, type Schemas } from "$core/api";
  import { t } from "$core/i18n.svelte";
  import { resource } from "$core/resource.svelte";
  import { Card, Segmented, Switch } from "$ui";
  import { blocked, fail } from "./common";
  import Load from "./Load.svelte";

  type Settings = Schemas["ReportSettings"];

  /** `null` from a daemon that does not offer the choice. */
  const settings = resource(async (signal) => {
    try {
      return await unwrap(api.GET("/notifications/report-settings", { signal }));
    } catch (error) {
      if (error instanceof ApiProblem && error.status === 404) return null;
      throw error;
    }
  });

  /** What was just chosen, until the daemon has it. */
  let pending = $state.raw<Settings | null>(null);
  const refused = $derived(blocked("admin"));

  async function change(next: Partial<Settings>): Promise<void> {
    if (!settings.data || pending) return;
    const body = { ...settings.data, ...next };
    pending = body;
    try {
      await unwrap(api.PUT("/notifications/report-settings", { body }));
      await settings.reload();
    } catch (error) {
      fail(error);
    } finally {
      pending = null;
    }
  }
</script>

{#if settings.data !== null}
  <Card title={t("system.notify.reports")} level={3}>
    <p class="muted">
      {t("system.notify.reportsHint")} <a href="#/sequence/reports">{t("system.notify.reportsOpen")}</a>
    </p>
    <Load res={settings}>
      {#snippet children(data)}
        {#if data}
          {const shown = $derived(pending ?? data)}
          {#if refused}<p class="reason">{refused}</p>{/if}
          <Segmented
            label={t("system.notify.language")}
            bind:value={() => shown.language ?? "en", (language) => void change({ language: language as Schemas["ReportLanguage"] })}
            options={[
              { value: "en", label: "English" },
              { value: "de", label: "Deutsch" },
            ]}
            disabled={refused !== undefined}
          />
          <Switch
            label={t("system.notify.savePage")}
            bind:checked={() => shown.savePage ?? true, (savePage) => void change({ savePage })}
            disabled={refused !== undefined}
          />
          <Switch
            label={t("system.notify.attachPage")}
            bind:checked={() => shown.attachPage ?? true, (attachPage) => void change({ attachPage })}
            disabled={refused !== undefined}
          />
        {/if}
      {/snippet}
    </Load>
  </Card>
{/if}

<style>
  p {
    overflow-wrap: anywhere;
  }

  .muted {
    color: var(--color-ink-muted);
  }

  .reason {
    color: var(--color-warning);
  }
</style>
