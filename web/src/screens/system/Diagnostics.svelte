<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* Report a problem: a zip with everything that helps to find its cause. */
  import { api, diagnosticsBundle, unwrap } from "$core/api";
  import { IN_APP } from "$core/daemon";
  import { formatBytes } from "$core/format";
  import { t } from "$core/i18n.svelte";
  import { resource } from "$core/resource.svelte";
  import { Button, Card, Segmented, Switch } from "$ui";
  import { blocked, done, fail } from "./common";

  const ISSUES = "https://github.com/acocalypso/ferrosky/issues";

  let days = $state("3");
  let includeGuideLogs = $state(true);
  let includeIncidents = $state(false);
  let includeLocation = $state(false);
  let creating = $state(false);

  const options = $derived({ days: Number(days), includeGuideLogs, includeIncidents, includeLocation });
  const notAllowed = $derived(blocked("admin"));
  const preview = resource((signal) =>
    unwrap(api.GET("/system/diagnostics/preview", { params: { query: options }, signal })),
  );

  /* The web view of Android neither downloads nor shares a file that a page made. */
  const zip = (name: string, content: Blob[]) => new File(content, name, { type: "application/zip" });
  const shares = IN_APP && navigator.canShare?.({ files: [zip("a.zip", [])] }) === true;

  async function create(): Promise<void> {
    creating = true;
    try {
      const name = preview.data?.fileName ?? "ferrosky-diagnostics.zip";
      const file = zip(name, [await diagnosticsBundle(options)]);
      if (shares) {
        await navigator.share({ files: [file] });
        return;
      }
      const link = document.createElement("a");
      link.href = URL.createObjectURL(file);
      link.download = name;
      link.click();
      setTimeout(() => URL.revokeObjectURL(link.href), 60_000);
      done(t("system.diagnostics.saved"));
    } catch (error) {
      if (!(error instanceof DOMException && error.name === "AbortError")) fail(error);
    } finally {
      creating = false;
    }
  }
</script>

<Card title={t("system.diagnostics.title")}>
  <div class="body">
    <p>{t("system.diagnostics.intro")}</p>
    <p>{t("system.diagnostics.privacy")}</p>
    <Segmented
      label={t("system.diagnostics.days")}
      options={[1, 3, 7, 14].map((count) => ({ value: String(count), label: t("system.diagnostics.days", { count }) }))}
      bind:value={days}
    />
    <Switch label={t("system.diagnostics.guideLogs")} bind:checked={includeGuideLogs} />
    <Switch label={t("system.diagnostics.incidents")} bind:checked={includeIncidents} />
    <Switch label={t("system.diagnostics.location")} bind:checked={includeLocation} />
    {#if preview.data}
      <details>
        <summary>
          {t("system.diagnostics.contents", { count: preview.data.files.length, size: formatBytes(preview.data.totalBytes) })}
        </summary>
        <ul>
          {#each preview.data.files as file (file.path)}
            <li><span>{file.path}</span><span class="tabular">{formatBytes(file.sizeBytes)}</span></li>
          {/each}
        </ul>
      </details>
    {/if}
    {#if IN_APP && !shares}
      <p>{t("system.diagnostics.inApp")}</p>
    {:else}
      <div class="actions">
        <Button variant="primary" busy={creating} disabledReason={notAllowed} onclick={() => void create()}>
          {t("system.diagnostics.create")}
        </Button>
      </div>
    {/if}
    <p><a href={ISSUES} target="_blank" rel="noreferrer">{t("system.diagnostics.report")}</a></p>
  </div>
</Card>

<style>
  .body {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
    max-width: 45rem;
  }

  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-2);
  }

  p {
    margin: 0;
    overflow-wrap: anywhere;
  }

  ul {
    max-height: 16rem;
    padding: 0;
    overflow-y: auto;
    list-style: none;
  }

  li {
    display: flex;
    justify-content: space-between;
    gap: var(--space-3);
    overflow-wrap: anywhere;
  }
</style>
