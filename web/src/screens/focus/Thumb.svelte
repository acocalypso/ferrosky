<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* The preview of one focus step, with the measured stars when asked for. */
  import { api, image, unwrap, type Schemas } from "$core/api";
  import { t } from "$core/i18n.svelte";
  import type { Step } from "./run";

  let { runId, step, stars = false }: { runId: string; step: Step; stars?: boolean } = $props();

  let url = $state("");
  let found = $state<Schemas["StepStar"][]>([]);
  let gone = $state(false);

  $effect(() => {
    const path = { id: runId, index: step.index };
    const controller = new AbortController();
    let made = "";
    url = "";
    found = [];
    gone = false;
    image(`/autofocus/runs/${path.id}/steps/${path.index}/preview`, controller.signal).then(
      (blob) => {
        if (!controller.signal.aborted) url = made = URL.createObjectURL(blob);
      },
      () => {
        if (!controller.signal.aborted) gone = true;
      },
    );
    if (stars) {
      unwrap(api.GET("/autofocus/runs/{id}/steps/{index}/stars", { params: { path }, signal: controller.signal })).then(
        (page) => (found = page.items),
        () => {},
      );
    }
    return () => {
      controller.abort();
      if (made) URL.revokeObjectURL(made);
    };
  });

  const size = $derived(step.preview);
</script>

{#if url && size}
  <svg viewBox="0 0 {size.width} {size.height}" role="img" aria-label={t("focus.steps.image", { number: step.index + 1 })}>
    <image href={url} width={size.width} height={size.height} />
    {#each found as star, i (i)}
      <circle cx={star.x} cy={star.y} r={Math.max(4, star.hfrPx * size.scale * 3)} class={{ unused: !star.used }} />
    {/each}
  </svg>
{:else}
  <span>{gone || !size ? t("focus.steps.noImage") : t("guiding.loading")}</span>
{/if}

<style>
  svg {
    display: block;
    width: 100%;
    height: auto;
  }

  circle {
    fill: none;
    stroke: var(--color-marker);
    stroke-width: 1.5;
    vector-effect: non-scaling-stroke;
  }

  .unused {
    stroke-dasharray: 3 3;
  }

  span {
    display: grid;
    place-content: center;
    aspect-ratio: 4 / 3;
    color: var(--color-ink-muted);
    font-size: var(--text-caption);
    text-align: center;
  }
</style>
