// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

/*
 * Own 24 px line drawings. Each value is one SVG path, stroked with currentColor.
 * A segment ending in "h.01" is a dot (round line caps).
 */
const circle = (cx: number, cy: number, r: number) =>
  `M${cx - r} ${cy}a${r} ${r} 0 1 0 ${2 * r} 0a${r} ${r} 0 1 0 ${-2 * r} 0`;

export const icons = {
  camera: `M3 8h4l2-3h6l2 3h4v12H3z${circle(12, 13.5, 3.5)}`,
  mount: `M5 8l11-5 3 6-11 5zM12 11v4M12 15l-5 7M12 15l5 7M12 15v7`,
  focuser: `M3 9h5v6H3zM8 7h8v10H8zM16 10h5v4h-5zM11 7v10M13 7v10`,
  "filter-wheel": `${circle(12, 12, 9)}${circle(12, 7, 2)}${circle(16.5, 14.5, 2)}${circle(7.5, 14.5, 2)}`,
  rotator: `M20 12a8 8 0 1 1-3-6.200M17 2v4h-4${circle(12, 12, 2)}`,
  dome: `M4 14a8 8 0 0 1 16 0M2 14h20M5 14v7h14v-7M10 6.300V14M14 6.300V14`,
  guider: `${circle(12, 12, 6)}M12 2v7M12 15v7M2 12h7M15 12h7`,
  "flat-panel": `M3 13h18v5H3zM7 9V5M12 9V3M17 9V5`,
  weather: `M7 18a4 4 0 0 1 0-8 5 5 0 0 1 9.500-1A4.500 4.500 0 0 1 17 18z`,
  safety: `M12 3l8 3v6c0 4.500-3.500 7.500-8 9-4.500-1.500-8-4.500-8-9V6zM8.500 12l2.500 2.500 4.500-5`,
  switch: `M8 7h8a5 5 0 0 1 0 10H8A5 5 0 0 1 8 7z${circle(16, 12, 2.5)}`,
  sequence: `M10 6h11M10 12h11M10 18h11M3 4l4 2-4 2zM4 12h2M4 18h2`,
  target: `${circle(12, 12, 9)}${circle(12, 12, 5)}M12 12h.01`,
  image: `M3 4h18v16H3zM3 17l6-6 4 4 3-3 5 5${circle(15.5, 8.5, 1.5)}`,
  settings: `M4 6h9M17 6h3M4 12h3M11 12h9M4 18h11M19 18h1${circle(15, 6, 2)}${circle(9, 12, 2)}${circle(17, 18, 2)}`,
  alert: `M12 3l10 18H2zM12 10v5M12 18h.01`,
  info: `${circle(12, 12, 9)}M12 11v6M12 7.500h.01`,
  check: `M4 13l5 5L20 6`,
  play: `M7 4l13 8-13 8z`,
  pause: `M7 4h3v16H7zM14 4h3v16h-3z`,
  stop: `M5 5h14v14H5z`,
  connect: `M3 12h6M15 12h6M9 7h2a5 5 0 0 1 0 10H9zM15 7v10`,
  disconnect: `M3 12h3M18 12h3M6 8h2a4 4 0 0 1 0 8H6zM18 8h-2a4 4 0 0 0 0 8h2zM12 3v4M12 17v4`,
  home: `M3 11l9-8 9 8M5 10v11h14V10M10 21v-6h4v6`,
  park: `M5 3h14v18H5zM9.500 17V7H13a3 3 0 0 1 0 6H9.500`,
  more: `${circle(5, 12, 1.2)}${circle(12, 12, 1.2)}${circle(19, 12, 1.2)}`,
  plus: `M12 4v16M4 12h16`,
  minus: `M4 12h16`,
  close: `M5 5l14 14M19 5L5 19`,
  "chevron-up": `M5 15l7-7 7 7`,
  "chevron-down": `M5 9l7 7 7-7`,
  "chevron-left": `M15 5l-7 7 7 7`,
  "chevron-right": `M9 5l7 7-7 7`,
  search: `${circle(10, 10, 6)}M14.500 14.500L21 21`,
  download: `M12 3v12M7 10l5 5 5-5M4 21h16`,
  plugin: `M9 3v5M15 3v5M6 8h12v3a6 6 0 0 1-12 0zM12 17v4`,
  night: `M20 14.500A8.500 8.500 0 1 1 9.500 4a7 7 0 0 0 10.500 10.500z`,
  day: `${circle(12, 12, 4)}M12 2v3M12 19v3M2 12h3M19 12h3M4.900 4.900L7 7M17 17l2.100 2.100M19.100 4.900L17 7M7 17l-2.100 2.100`,
  atlas: `M12 2l2.500 7.500L22 12l-7.500 2.500L12 22l-2.500-7.500L2 12l7.500-2.500z`,
  layers: `M12 3l9 5-9 5-9-5zM3 12l9 5 9-5M3 16l9 5 9-5`,
  clock: `${circle(12, 12, 9)}M12 7v5l3.500 2`,
  frame: `M3 7h18v10H3zM12 10v4M10 12h4`,
  follow: `${circle(12, 12, 3)}M12 3v3M12 18v3M3 12h3M18 12h3M5 5l3 0M5 5l0 3M19 19l-3 0M19 19l0-3`,
  compass: `${circle(12, 12, 9)}M15.500 8.500l-2 5-5 2 2-5z`,
  star: `M12 3l2.700 5.800 6.300.800-4.600 4.400 1.200 6.300L12 17.200l-5.600 3.100 1.200-6.300L3 9.600l6.300-.800z`,
  fit: `M4 9V4h5M15 4h5v5M20 15v5h-5M9 20H4v-5`,
} as const;

/** Names accepted by `Icon`. */
export type IconName = keyof typeof icons;
