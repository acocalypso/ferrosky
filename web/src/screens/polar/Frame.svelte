<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* The alignment frame with the reference star and the correction points; a tap picks a star. */
  import { api, image, unwrap, type Schemas } from "$core/api";
  import { t } from "$core/i18n.svelte";

  interface Props {
    frame: Schemas["PolarFrameEvent"];
    /** Absent when a star cannot be chosen now. */
    onpick?: ((x: number, y: number) => void) | undefined;
  }
  let { frame, onpick }: Props = $props();

  let shown = $state<{ url: string; width: number; height: number } | null>(null);
  let svg: SVGSVGElement | undefined = $state();
  const id = $derived(frame.imageId);

  $effect(() => {
    const wanted = id;
    const controller = new AbortController();
    Promise.all([
      unwrap(api.GET("/images/{id}", { params: { path: { id: wanted } }, signal: controller.signal })),
      image(`/images/${wanted}/preview`, controller.signal),
    ]).then(
      ([info, blob]) => {
        if (controller.signal.aborted) return;
        if (shown) URL.revokeObjectURL(shown.url);
        shown = { url: URL.createObjectURL(blob), width: info.widthPx, height: info.heightPx };
      },
      // The previous frame stays.
      () => {},
    );
    return () => controller.abort();
  });
  $effect(() => () => {
    if (shown) URL.revokeObjectURL(shown.url);
  });

  function pick(event: MouseEvent): void {
    const matrix = svg?.getScreenCTM();
    if (!matrix || !onpick) return;
    const at = new DOMPoint(event.clientX, event.clientY).matrixTransform(matrix.inverse());
    if (at.x >= 0 && at.y >= 0) onpick(at.x, at.y);
  }

  const points = (c: Schemas["PolarCorrectionDto"], via: "altitude" | "azimuth") =>
    [c.origin, c[via], c.total].map((p) => p.join(",")).join(" ");
  const overlay = $derived(frame.overlay);
  const radius = $derived((shown?.width ?? 0) / 60);
</script>

{#if shown}
  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions -->
  <svg bind:this={svg} viewBox="0 0 {shown.width} {shown.height}" role="img" aria-label={t("polar.frame.label")} onclick={pick}>
    <image href={shown.url} width={shown.width} height={shown.height} />
    {#if overlay}
      <circle cx={overlay.referenceStarPx[0]} cy={overlay.referenceStarPx[1]} r={radius} />
      {#if overlay.correction}
        <polyline points={points(overlay.correction, "altitude")} />
        <polyline class="azimuth" points={points(overlay.correction, "azimuth")} />
        <circle cx={overlay.correction.total[0]} cy={overlay.correction.total[1]} r={radius / 2} />
      {/if}
    {/if}
  </svg>
{/if}

<style>
  svg {
    display: block;
    width: 100%;
    height: auto;
    max-height: 60vh;
  }

  circle,
  polyline {
    fill: none;
    stroke: var(--color-marker);
    stroke-width: 2;
    vector-effect: non-scaling-stroke;
  }

  .azimuth {
    stroke-dasharray: 8 4;
  }
</style>
