<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* The sharpest frame of a target. A picture that cannot be read leaves the report readable. */
  import { image } from "$core/api";
  import { t } from "$core/i18n.svelte";

  let { path, name }: { path: string; name: string } = $props();
  let url = $state("");
  let gone = $state(false);

  $effect(() => {
    const controller = new AbortController();
    let made = "";
    gone = false;
    image(path, controller.signal).then(
      (blob) => {
        if (!controller.signal.aborted) url = made = URL.createObjectURL(blob);
      },
      () => (gone = !controller.signal.aborted),
    );
    return () => {
      controller.abort();
      url = "";
      if (made) URL.revokeObjectURL(made);
    };
  });
</script>

{#if !gone}
  <figure>
    <div>{#if url}<img src={url} alt="{t('sequence.reports.picture')}, {name}" />{/if}</div>
    <figcaption>{t("sequence.reports.picture")}</figcaption>
  </figure>
{/if}

<style>
  figure {
    min-width: 0;
  }

  /* As high as the chart beside it, also before the picture is there. */
  div {
    height: 190px;
  }

  img {
    display: block;
    max-width: 100%;
    height: 100%;
    object-fit: contain;
    object-position: left;
  }

  figcaption {
    color: var(--color-ink-muted);
    font-size: var(--text-caption);
  }
</style>
