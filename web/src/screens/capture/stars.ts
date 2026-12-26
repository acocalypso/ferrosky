// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// Rings and numbers for the stars of a picture.

import type { Schemas } from "$core/api";

export type Stars = Schemas["ImageStarsDto"];

/** Stars asked for; the daemon sends the brightest first. */
export const STAR_LIMIT = 500;
/** Numbers while the whole picture is small on the screen, so a dense field stays readable. */
const LABELS = 60;
/** Screen area per ring in square pixels: a small picture shows only the brightest stars. */
const AREA_PX2 = 900;
/** Ring radius in half-flux radii, and the least on the screen. */
const RING_HFR = 2.5;
const RING_MIN_PX = 6;
const LABEL = { width: 26, height: 14 };

export interface Mark {
  /** Position and radius in pixels of the picture. */
  x: number;
  y: number;
  r: number;
  hfr: number;
  /** Whether the number has room beside the ring. */
  labelled: boolean;
}

/** `scale`: screen pixels per pixel of the picture. */
export function marks(stars: Stars, scale: number, rotated: boolean): Mark[] {
  const limit = scale >= 1 ? STAR_LIMIT : LABELS;
  const taken: { x: number; y: number }[] = [];
  const room = Math.ceil((stars.widthPx * stars.heightPx * scale * scale) / AREA_PX2);
  return stars.stars.slice(0, room).map((star) => {
    // Positions count from the middle of the first pixel.
    const x = rotated ? stars.widthPx - star.xPx - 0.5 : star.xPx + 0.5;
    const y = rotated ? stars.heightPx - star.yPx - 0.5 : star.yPx + 0.5;
    const r = Math.max(star.hfrPx * RING_HFR, RING_MIN_PX / scale);
    const at = { x: (x + r) * scale, y: y * scale };
    const labelled =
      taken.length < limit &&
      at.x + LABEL.width <= stars.widthPx * scale &&
      !taken.some((o) => Math.abs(o.x - at.x) < LABEL.width && Math.abs(o.y - at.y) < LABEL.height);
    if (labelled) taken.push(at);
    return { x, y, r, hfr: star.hfrPx, labelled };
  });
}
