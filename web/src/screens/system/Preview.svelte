<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import { ApiProblem, image } from "$core/api";
  import { formatBytes } from "$core/format";
  import { problemText, t } from "$core/i18n.svelte";
  import { Button, Card, ImageView, Skeleton } from "$ui";
  import { fail } from "./common";
  import { isImage } from "./logic";

  interface Props {
    root: string;
    /** Path below the root. */
    file: string;
    name: string;
    size?: number | null | undefined;
  }
  let { root, file, name, size }: Props = $props();

  const url = (what: string) =>
    `/files/${encodeURIComponent(root)}/${what}?path=${encodeURIComponent(file)}`;
  let picture = $state.raw<Blob | null>(null);
  let error = $state("");
  let downloading = $state(false);

  $effect(() => {
    if (!isImage(name)) return;
    const controller = new AbortController();
    image(url("preview"), controller.signal).then(
      (blob) => (picture = blob),
      (e: unknown) => {
        if (!controller.signal.aborted) error = problemText(e);
      },
    );
    return () => controller.abort();
  });

  let card: HTMLElement | undefined = $state();
  // The list may be long: bring the chosen file into view (after the shell has moved focus).
  $effect(() => {
    const frame = requestAnimationFrame(() => card?.scrollIntoView?.({ block: "nearest" }));
    return () => cancelAnimationFrame(frame);
  });

  async function download() {
    downloading = true;
    try {
      const href = URL.createObjectURL(await image(url("download")));
      const link = document.createElement("a");
      link.href = href;
      link.download = name;
      link.click();
      setTimeout(() => URL.revokeObjectURL(href), 10_000);
    } catch (e) {
      fail(e instanceof ApiProblem ? e : new ApiProblem(0, { reason: "network" }));
    } finally {
      downloading = false;
    }
  }
</script>

<div bind:this={card}>
  <Card title={name} level={3}>
    <div class="actions">
      <Button variant="primary" icon="image" busy={downloading} onclick={() => void download()}>
        {t("system.files.download")}
      </Button>
      <span>{formatBytes(size)}</span>
      <a href="#{location.hash.slice(1).split('?')[0]}">{t("system.close")}</a>
    </div>
    {#if !isImage(name)}
      <p>{t("system.files.noPreview")}</p>
    {:else if error}
      <p role="alert" class="problem">{error}</p>
    {:else if !picture}
      <Skeleton label={t("system.loading")} height={200} />
    {:else}
      <div class="view">
        <ImageView
          label={name}
          source={picture}
          labels={{ zoomIn: t("system.files.zoomIn"), zoomOut: t("system.files.zoomOut"), fit: t("system.files.fit"), actualSize: t("system.files.actualSize") }}
          emptyText={t("system.files.noPreview")}
          errorText={t("system.files.decode")}
        />
      </div>
    {/if}
  </Card>
</div>

<style>
  .actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-3);
  }

  .actions a {
    display: inline-flex;
    align-items: center;
    min-height: var(--hit-min);
    margin-left: auto;
  }

  .view {
    height: min(60dvh, 32rem);
    min-height: 14rem;
  }

  .problem {
    color: var(--color-danger);
    overflow-wrap: anywhere;
  }
</style>
