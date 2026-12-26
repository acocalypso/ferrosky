// SPDX-License-Identifier: MPL-2.0 AND MIT
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Christian Wöhrle
// Ported-From: celestia-atlas@679cb16d0e1d177ccf830db543d1245047f0674e src/core/sky-survey.js
//
// The NESTED HEALPix address of a sky direction in an equatorial HiPS survey, and a flat
// (tangent plane) cut-out of it, north up and east left. Follows crates/hips/src/geometry.rs.

export interface Pixel {
  /** NESTED tile index at the requested order. */
  index: number;
  column: number;
  row: number;
}

const RAD = Math.PI / 180;

/** Which tile and pixel of an ICRS survey with `width` pixel tiles shows a position. */
export function locate(raDeg: number, decDeg: number, order: number, width: number): Pixel {
  const side = 2 ** order * width;
  const z = Math.sin(decDeg * RAD);
  const turns = ((((raDeg / 90) % 4) + 4) % 4);
  let face: number;
  let i: number;
  let j: number;
  if (Math.abs(z) <= 2 / 3) {
    const ascending = side * (0.5 + turns - z * 0.75);
    const descending = side * (0.5 + turns + z * 0.75);
    const af = Math.floor(Math.floor(ascending) / side);
    const df = Math.floor(Math.floor(descending) / side);
    face = af === df ? (af % 4) + 4 : af < df ? af % 4 : (df % 4) + 8;
    i = Math.floor(descending) % side;
    j = side - (Math.floor(ascending) % side) - 1;
  } else {
    const quadrant = Math.min(3, Math.floor(turns));
    const radius = side * Math.sqrt(3 * (1 - Math.abs(z)));
    const ascending = Math.min(side - 1, Math.floor((turns - quadrant) * radius));
    const descending = Math.min(side - 1, Math.floor((1 - (turns - quadrant)) * radius));
    face = z >= 0 ? quadrant : quadrant + 8;
    i = z >= 0 ? side - descending - 1 : ascending;
    j = z >= 0 ? side - ascending - 1 : descending;
  }
  i = Math.max(0, Math.min(side - 1, i));
  j = Math.max(0, Math.min(side - 1, j));
  const tx = Math.floor(i / width);
  const ty = Math.floor(j / width);
  let nested = 0;
  for (let bit = 0; bit < order; bit++) {
    nested += (((tx >> bit) & 1) + 2 * ((ty >> bit) & 1)) * 4 ** bit;
  }
  return { index: face * 4 ** order + nested, column: j % width, row: i % width };
}

export interface Cutout {
  width: number;
  height: number;
  /** Angle across `width`. */
  fovDeg: number;
  raDeg: number;
  decDeg: number;
}

/** Image pixels per tangent plane unit. */
export const scaleOf = (c: Cutout): number => c.width / (2 * Math.tan((c.fovDeg * RAD) / 2));

/** The sky position of an image pixel. */
export function direction(c: Cutout, x: number, y: number): { raDeg: number; decDeg: number } {
  const scale = scaleOf(c);
  const east = (c.width / 2 - x) / scale;
  const north = (c.height / 2 - y) / scale;
  const sin = Math.sin(c.decDeg * RAD);
  const cos = Math.cos(c.decDeg * RAD);
  const depth = cos - north * sin;
  return {
    raDeg: (((c.raDeg + Math.atan2(east, depth) / RAD) % 360) + 360) % 360,
    decDeg: Math.atan2(sin + north * cos, Math.hypot(east, depth)) / RAD,
  };
}

/** The lowest order at least as sharp as the cut-out, within the survey's orders. */
export function orderFor(c: Cutout, tileWidth: number, maxOrder: number): number {
  const want = c.fovDeg / c.width;
  // A HEALPix face is about 58.6 degrees wide.
  const order = Math.ceil(Math.log2(58.6 / (tileWidth * want)));
  return Math.max(0, Math.min(maxOrder, order));
}

export interface Sampling {
  tiles: number[];
  /** Per output pixel: index into `tiles` and the offset inside the tile. */
  tile: Uint16Array;
  offset: Uint32Array;
}

/** Which tile pixels make up the cut-out. */
export function sampling(c: Cutout, order: number, tileWidth: number): Sampling {
  const tiles: number[] = [];
  const tile = new Uint16Array(c.width * c.height);
  const offset = new Uint32Array(c.width * c.height);
  for (let y = 0, at = 0; y < c.height; y++) {
    for (let x = 0; x < c.width; x++, at++) {
      const sky = direction(c, x + 0.5, y + 0.5);
      const pixel = locate(sky.raDeg, sky.decDeg, order, tileWidth);
      let n = tiles.indexOf(pixel.index);
      if (n < 0) n = tiles.push(pixel.index) - 1;
      tile[at] = n;
      offset[at] = pixel.row * tileWidth + pixel.column;
    }
  }
  return { tiles, tile, offset };
}

/** The API path of one tile. */
export const tilePath = (source: string, order: number, index: number): string =>
  `/surveys/${encodeURIComponent(source)}/tiles/${order}/${Math.floor(index / 10000) * 10000}/${index}.jpg`;
