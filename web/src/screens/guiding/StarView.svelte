<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* The crop around the guide star, refreshed at most every few seconds. */
  import { image, type Schemas } from "$core/api";
  import { formatNumber } from "$core/format";
  import { t } from "$core/i18n.svelte";
  import { Card, Stat } from "$ui";
  import { starPixels } from "./graph";

  let { guider }: { guider: Schemas["GuiderStateDto"] } = $props();

  const REFRESH_MS = 3000;
  let canvas: HTMLCanvasElement | undefined = $state();
  let shown = $state(false);
  let loadedAt = 0;
  let loading = false;

  $effect(() => {
    void guider.frameNumber;
    if (!guider.star || loading || document.hidden || Date.now() - loadedAt < REFRESH_MS) return;
    loading = true;
    loadedAt = Date.now();
    image("/guider/star/image?size=48")
      .then(async (blob) => {
        const crop = starPixels(await blob.arrayBuffer());
        const context = canvas?.getContext("2d");
        if (!crop || !canvas || !context) return;
        canvas.width = canvas.height = crop.side;
        const out = context.createImageData(crop.side, crop.side);
        crop.grey.forEach((v, i) => out.data.set([v, v, v, 255], i * 4));
        context.putImageData(out, 0, 0);
        shown = true;
      })
      // No frame yet, or a guider without images: the numbers stay.
      .catch(() => (shown = false))
      .finally(() => (loading = false));
  });
</script>

<Card title={t("guiding.star.title")}>
  <div class="star">
    <canvas bind:this={canvas} class={{ hidden: !shown || !guider.star }} aria-label={t("guiding.star.image")}
    ></canvas>
    <div class="values">
      <Stat label="SNR" value={guider.star ? formatNumber(guider.star.snr, 1) : null} missingText={t("guiding.none")} />
      <Stat
        label="HFD"
        value={guider.star ? formatNumber(guider.star.hfd, 2) : null}
        unit="px"
        missingText={t("guiding.none")}
      />
      <Stat label={t("guiding.star.used")} value={guider.starsUsed} />
    </div>
  </div>
</Card>

<style>
  .star {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-section);
    align-items: center;
  }

  canvas {
    width: clamp(9rem, 14vw, 13rem);
    height: auto;
    aspect-ratio: 1;
    border-radius: var(--radius-control);
    image-rendering: pixelated;
    background: var(--color-viewport);
  }

  .hidden {
    display: none;
  }

  .values {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-section);
    flex: 1 1 7rem;
  }
</style>
