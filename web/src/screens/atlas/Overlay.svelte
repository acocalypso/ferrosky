<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /*
   * The camera fields over the map. Drawn here and not by the viewer, which knows one field in
   * the middle of the map and in its own colours.
   */
  import type { Position } from "../targets/logic";
  import type { Frame } from "./frame.svelte";
  import { cameraPoint, outline, panels, type FieldSize } from "./logic";
  import type { AtlasSettings } from "./settings.svelte";
  import type { Sky } from "./sky.svelte";

  interface Props {
    sky: Sky;
    frame: Frame;
    settings: AtlasSettings;
    /** Mark the middle of the map. */
    cross: boolean;
  }
  let { sky, frame, settings, cross }: Props = $props();

  /** An SVG path, or an empty one when a point is behind the viewer. */
  function path(points: readonly Position[], close = true): string {
    const at = points.map((point) => sky.project(point));
    if (at.some((point) => point === null)) return "";
    return `M${at.map((point) => `${point!.x.toFixed(1)} ${point!.y.toFixed(1)}`).join("L")}${close ? "Z" : ""}`;
  }
  const rotation = $derived(settings.rotation);

  const camera = $derived.by(() => {
    const [center, field] = [frame.center, frame.field];
    if (!center || !field || (!frame.camera && !frame.isMosaic)) return { frames: "", top: "" };
    const places = frame.isMosaic ? panels(center, field, rotation, frame.mosaic) : [center];
    // The mark says where the top of the picture is.
    const high = field.heightDeg / 2 + (frame.isMosaic ? ((frame.mosaic.rows - 1) * field.heightDeg * (1 - frame.mosaic.overlap)) / 2 : 0);
    return {
      frames: places.map((place) => path(outline(place, field, rotation))).join(""),
      top: path([cameraPoint(center, rotation, 0, high), cameraPoint(center, rotation, 0, high * 1.12)], false),
    };
  });
  const second = $derived.by(() => {
    const [center, field] = [frame.center, frame.second as FieldSize | null];
    return center && field && settings.showSecond ? path(outline(center, field, rotation)) : "";
  });
  const middle = $derived(`M${sky.width / 2 - 9} ${sky.height / 2}h18M${sky.width / 2} ${sky.height / 2 - 9}v18`);
</script>

<svg aria-hidden="true" width={sky.width} height={sky.height}>
  {#each ["halo", "line"] as layer (layer)}
    <g class={layer}>
      <path class="second" d={second} />
      <path class="camera" d={camera.frames + camera.top} data-testid={layer === "line" ? "atlas-field" : undefined} />
      {#if cross}<path d={middle} />{/if}
    </g>
  {/each}
</svg>

<style>
  svg {
    position: absolute;
    inset: 0;
    pointer-events: none;
    fill: none;
  }
  .line {
    stroke: var(--color-accent);
    stroke-width: 2;
  }
  .halo {
    stroke: rgb(0 0 0 / 0.7);
    stroke-width: 4;
  }
  .line .second {
    stroke: var(--color-attention);
    stroke-dasharray: 7 5;
  }
  /* The map is dark in every theme, the accent of the day theme is not made for that. */
  :global([data-theme="day"]) .line {
    stroke: #70d9ce;
  }
  :global([data-theme="day"]) .line .second {
    stroke: #e6b86a;
  }
</style>
