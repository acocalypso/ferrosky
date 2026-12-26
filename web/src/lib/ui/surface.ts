// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

/*
 * Redraw scheduling for canvases and charts: draws only after a request, a size, pixel ratio or
 * theme change, never while the page is hidden, and releases everything on destroy.
 */

export interface Surface {
  request(): void;
  destroy(): void;
}

export function watchSurface(element: Element, draw: () => void): Surface {
  let frame = 0;
  let pending = false;
  let dead = false;

  const run = () => {
    frame = 0;
    if (dead || document.hidden) return;
    pending = false;
    draw();
  };
  const request = () => {
    pending = true;
    if (!dead && !frame && !document.hidden) frame = requestAnimationFrame(run);
  };
  const visibility = () => {
    if (document.hidden) {
      cancelAnimationFrame(frame);
      frame = 0;
    } else if (pending) {
      request();
    }
  };

  const resize =
    typeof ResizeObserver === "function" ? new ResizeObserver(() => request()) : undefined;
  resize?.observe(element);
  const theme = new MutationObserver(() => request());
  theme.observe(document.documentElement, {
    attributes: true,
    attributeFilter: ["data-theme", "style"],
  });
  document.addEventListener("visibilitychange", visibility);

  let ratio: MediaQueryList | undefined;
  const ratioChanged = () => {
    watchRatio();
    request();
  };
  const watchRatio = () => {
    ratio?.removeEventListener("change", ratioChanged);
    ratio = window.matchMedia?.(`(resolution: ${window.devicePixelRatio}dppx)`);
    ratio?.addEventListener("change", ratioChanged);
  };
  watchRatio();
  request();

  return {
    request,
    destroy() {
      dead = true;
      cancelAnimationFrame(frame);
      resize?.disconnect();
      theme.disconnect();
      ratio?.removeEventListener("change", ratioChanged);
      document.removeEventListener("visibilitychange", visibility);
    },
  };
}

/** Resolves a colour token to a value a canvas accepts, at `element`'s theme. */
export function tokenColor(element: HTMLElement, name: string): string {
  const probe = document.createElement("span");
  probe.style.color = `var(${name})`;
  element.appendChild(probe);
  const color = getComputedStyle(probe).color;
  probe.remove();
  return color;
}

/** Sizes a canvas for the device pixel ratio and returns a context in CSS pixels. */
export function prepare(
  canvas: HTMLCanvasElement,
): { context: CanvasRenderingContext2D; width: number; height: number; ratio: number } | null {
  const width = canvas.clientWidth;
  const height = canvas.clientHeight;
  const context = canvas.getContext("2d");
  if (!context || width === 0 || height === 0) return null;
  const ratio = window.devicePixelRatio || 1;
  canvas.width = Math.round(width * ratio);
  canvas.height = Math.round(height * ratio);
  context.setTransform(ratio, 0, 0, ratio, 0, 0);
  return { context, width, height, ratio };
}
