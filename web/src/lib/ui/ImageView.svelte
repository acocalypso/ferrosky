<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import type { Snippet } from "svelte";
  import { onMount, untrack } from "svelte";
  import IconButton from "./IconButton.svelte";
  import { prepare, tokenColor, watchSurface, type Surface } from "./surface";
  import type { ImageLabels, ImageSource, OverlayView } from "./types";
  import { clampView, fitView, zoomAt, type Size, type View } from "./view";

  interface Props {
    /** Accessible name and description of the image. */
    label: string;
    /** `null` shows `emptyText`. A Blob is decoded and released by the component. */
    source: ImageSource | null;
    labels: ImageLabels;
    emptyText: string;
    /** Shown when a Blob cannot be decoded. */
    errorText: string;
    /** Markers, positioned in image pixels. */
    overlay?: Snippet<[OverlayView]>;
    /** More controls in the row below the image. */
    bar?: Snippet;
    /** Show the picture turned by half a turn. The overlay stays upright and turns its positions itself. */
    rotated?: boolean;
    /** Width of the original when `source` is a reduced preview: 1:1 then means its pixels. */
    fullWidth?: number;
    /** The user looks closer than `source` has pixels, or went back to the whole image. */
    onmagnify?: (magnified: boolean) => void;
  }
  let { label, source, labels, emptyText, errorText, overlay, bar, rotated = false, fullWidth, onmagnify }: Props = $props();

  let frame: HTMLDivElement | undefined = $state();
  let canvas: HTMLCanvasElement | undefined = $state();
  let surface: Surface | undefined;
  let picture: ImageBitmap | HTMLImageElement | HTMLCanvasElement | null = null;
  /** The decoded Blob in `picture`; it stays open until the next picture replaces it. */
  let decoded: ImageBitmap | null = null;
  let image = $state<Size | null>(null);
  let failed = $state(false);
  let view = $state<View>({ scale: 1, x: 0, y: 0 });
  /** Follow the frame size until the user zooms or pans. */
  let fitted = true;
  const pointers = new Map<number, { x: number; y: number }>();

  const room = (): Size => ({
    width: frame?.clientWidth ?? 0,
    height: frame?.clientHeight ?? 0,
  });

  function draw() {
    if (!canvas || !frame) return;
    const ready = prepare(canvas);
    if (!ready) return;
    const { context, width, height } = ready;
    context.clearRect(0, 0, width, height);
    if (!picture || !image) return;
    const size = room();
    const next = fitted ? fitView(image, size) : clampView(view, image, size);
    if (next.scale !== view.scale || next.x !== view.x || next.y !== view.y) view = next;
    // Sharp pixels when magnified, so stars can be judged.
    context.imageSmoothingEnabled = next.scale < 1;
    const w = image.width * next.scale;
    const h = image.height * next.scale;
    const paint = () => {
      if (!picture) return;
      context.save();
      if (rotated) {
        context.translate(2 * next.x + w, 2 * next.y + h);
        context.rotate(Math.PI);
      }
      context.drawImage(picture, next.x, next.y, w, h);
      context.restore();
    };
    paint();
    if (frame.closest("[data-theme]")?.getAttribute("data-theme") === "night") {
      // Greyscale first, so blue and green detail stays visible in red.
      context.globalCompositeOperation = "saturation";
      context.fillStyle = "black";
      context.fillRect(next.x, next.y, w, h);
      // Multiplying by pure red leaves green and blue at zero.
      context.globalCompositeOperation = "multiply";
      context.fillStyle = tokenColor(frame, "--color-ink");
      context.fillRect(next.x, next.y, w, h);
      // Keep transparency of the source.
      context.globalCompositeOperation = "destination-in";
      paint();
      context.globalCompositeOperation = "source-over";
    }
  }

  function change(next: View) {
    fitted = false;
    view = next;
    if (view.scale * (window.devicePixelRatio || 1) > 1) onmagnify?.(true);
    surface?.request();
  }

  function zoom(scale: number, at?: { x: number; y: number }) {
    if (!image) return;
    const size = room();
    const point = at ?? { x: size.width / 2, y: size.height / 2 };
    change(zoomAt(view, scale, point.x, point.y, image, size));
  }

  function fit() {
    fitted = true;
    onmagnify?.(false);
    if (image) view = fitView(image, room());
    surface?.request();
  }

  /** One pixel of the original on one pixel of the screen. */
  const actualScale = () =>
    (fullWidth && image ? fullWidth / image.width : 1) / (window.devicePixelRatio || 1);
  const actualSize = () => zoom(actualScale());

  function pan(dx: number, dy: number) {
    if (image) change(clampView({ ...view, x: view.x + dx, y: view.y + dy }, image, room()));
  }

  const local = (event: { clientX: number; clientY: number }) => {
    const box = frame?.getBoundingClientRect();
    return { x: event.clientX - (box?.left ?? 0), y: event.clientY - (box?.top ?? 0) };
  };

  function move(event: PointerEvent) {
    const last = pointers.get(event.pointerId);
    if (!last || !image) return;
    const at = local(event);
    const other = [...pointers].find(([id]) => id !== event.pointerId)?.[1];
    pointers.set(event.pointerId, at);
    if (!other) {
      pan(at.x - last.x, at.y - last.y);
      return;
    }
    const before = Math.hypot(last.x - other.x, last.y - other.y);
    const after = Math.hypot(at.x - other.x, at.y - other.y);
    if (before <= 0) return;
    zoom(view.scale * (after / before), { x: (at.x + other.x) / 2, y: (at.y + other.y) / 2 });
    pan((at.x - last.x) / 2, (at.y - last.y) / 2);
  }

  function keydown(event: KeyboardEvent) {
    if (event.ctrlKey || event.metaKey || event.altKey) return;
    const step = 48;
    const actions: Record<string, () => void> = {
      "+": () => zoom(view.scale * 1.25),
      "=": () => zoom(view.scale * 1.25),
      "-": () => zoom(view.scale / 1.25),
      "0": fit,
      "1": actualSize,
      ArrowLeft: () => pan(step, 0),
      ArrowRight: () => pan(-step, 0),
      ArrowUp: () => pan(0, step),
      ArrowDown: () => pan(0, -step),
    };
    const action = actions[event.key];
    if (!action) return;
    event.preventDefault();
    action();
  }

  onMount(() => {
    if (!frame) return;
    surface = watchSurface(frame, draw);
    // Not passive: the wheel zooms the image instead of scrolling the page.
    const wheel = (event: WheelEvent) => {
      if (!image) return;
      event.preventDefault();
      const delta = event.deltaMode === 1 ? event.deltaY * 16 : event.deltaY;
      zoom(view.scale * Math.exp(-delta * 0.0015), local(event));
    };
    const node = frame;
    node.addEventListener("wheel", wheel, { passive: false });
    return () => {
      node.removeEventListener("wheel", wheel);
      surface?.destroy();
      decoded?.close();
    };
  });

  $effect(() => {
    void rotated;
    surface?.request();
  });

  $effect(() => {
    const value = source;
    let cancelled = false;
    const use = (next: typeof picture) => {
      const size = next
        ? {
            width: next instanceof HTMLImageElement ? next.naturalWidth : next.width,
            height: next instanceof HTMLImageElement ? next.naturalHeight : next.height,
          }
        : null;
      const before = untrack(() => image);
      // A new frame of the same size keeps the zoom, so focus can be watched on one star.
      if (!size || !before) fitted = true;
      else if (before.width !== size.width || before.height !== size.height) {
        // The same picture in another resolution keeps the visible part.
        const same = Math.abs(before.width / before.height - size.width / size.height) < 0.01;
        if (same) view = { ...untrack(() => view), scale: (untrack(() => view).scale * before.width) / size.width };
        else fitted = true;
      }
      if (decoded !== next) decoded?.close();
      decoded = null;
      picture = next;
      image = size && size.width > 0 && size.height > 0 ? size : null;
      surface?.request();
    };
    failed = false;
    if (value instanceof Blob) {
      createImageBitmap(value).then(
        (bitmap) => {
          if (cancelled) {
            bitmap.close();
            return;
          }
          use(bitmap);
          decoded = bitmap;
        },
        () => {
          if (cancelled) return;
          failed = true;
          use(null);
        },
      );
    } else {
      untrack(() => use(value));
    }
    return () => {
      cancelled = true;
    };
  });
</script>

<div class="viewer">
  <!-- An application region: it handles arrows and zoom keys itself. -->
  <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
  <div
    bind:this={frame}
    class="frame"
    role="application"
    aria-label={label}
    tabindex="0"
    onkeydown={keydown}
    onpointerdown={(event) => {
      event.currentTarget.setPointerCapture?.(event.pointerId);
      pointers.set(event.pointerId, local(event));
    }}
    onpointermove={move}
    onpointerup={(event) => pointers.delete(event.pointerId)}
    onpointercancel={(event) => pointers.delete(event.pointerId)}
    onlostpointercapture={(event) => pointers.delete(event.pointerId)}
    ondblclick={(event) => (fitted ? zoom(actualScale(), local(event)) : fit())}
  >
    <canvas bind:this={canvas} aria-hidden="true"></canvas>
    {#if image && overlay}
      <div
        class="overlay"
        style:width="{image.width}px"
        style:height="{image.height}px"
        style:transform="translate({view.x}px, {view.y}px) scale({view.scale})"
      >
        {@render overlay({ scale: view.scale, width: image.width, height: image.height })}
      </div>
    {/if}
    {#if failed}<p role="alert">{errorText}</p>
    {:else if !source}<p>{emptyText}</p>{/if}
  </div>
  <div class="tools">
    {@render bar?.()}
    <div class="zoom">
    <IconButton icon="minus" label={labels.zoomOut} disabled={!image} onclick={() => zoom(view.scale / 1.5)} />
    <IconButton icon="plus" label={labels.zoomIn} disabled={!image} onclick={() => zoom(view.scale * 1.5)} />
    <IconButton icon="fit" label={labels.fit} disabled={!image} onclick={fit} />
    <button type="button" class="fs-btn" aria-disabled={image ? undefined : "true"} onclick={actualSize}>
      {labels.actualSize}
    </button>
    </div>
  </div>
</div>

<style>
  .viewer {
    display: flex;
    flex-direction: column;
    gap: var(--space-2);
    width: 100%;
    height: 100%;
    min-width: 0;
    min-height: 0;
  }

  .frame {
    position: relative;
    flex: 1;
    min-height: 200px;
    overflow: hidden;
    background: var(--color-viewport);
    border: var(--stroke-line) solid var(--color-line-subtle);
    border-radius: var(--radius-control);
    cursor: grab;
    touch-action: none;
    user-select: none;
    -webkit-user-select: none;
  }

  canvas {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
  }

  .overlay {
    position: absolute;
    top: 0;
    left: 0;
    transform-origin: 0 0;
    pointer-events: none;
    color: var(--color-marker);
  }

  p {
    position: absolute;
    inset: 0;
    display: grid;
    place-content: center;
    padding: var(--space-4);
    text-align: center;
  }

  .tools {
    display: flex;
    justify-content: space-between;
    flex-wrap: wrap;
    gap: var(--space-inline);
  }

  .zoom {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-inline);
    margin-inline: auto;
  }

  .tools > :global(:not(:only-child).zoom) {
    margin-inline-end: 0;
  }
</style>
