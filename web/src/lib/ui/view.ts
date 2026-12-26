// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

/** Pan and zoom arithmetic of `ImageView`. All positions are CSS pixels of the frame. */

export interface View {
  scale: number;
  x: number;
  y: number;
}

export interface Size {
  width: number;
  height: number;
}

export const MAX_SCALE = 16;

/** The whole image, centred. */
export function fitView(image: Size, frame: Size): View {
  const scale = Math.min(frame.width / image.width, frame.height / image.height) || 1;
  return {
    scale,
    x: (frame.width - image.width * scale) / 2,
    y: (frame.height - image.height * scale) / 2,
  };
}

/** Smallest scale the user can zoom out to. */
export function minScale(image: Size, frame: Size): number {
  return Math.min(fitView(image, frame).scale, 1) / 2;
}

/** Keeps the image centred when it is smaller than the frame and covering it otherwise. */
export function clampView(view: View, image: Size, frame: Size): View {
  const axis = (offset: number, size: number, room: number) =>
    size <= room ? (room - size) / 2 : Math.min(0, Math.max(room - size, offset));
  return {
    scale: view.scale,
    x: axis(view.x, image.width * view.scale, frame.width),
    y: axis(view.y, image.height * view.scale, frame.height),
  };
}

/** Zooms to `scale` keeping the image point under (`px`, `py`) where it is. */
export function zoomAt(
  view: View,
  scale: number,
  px: number,
  py: number,
  image: Size,
  frame: Size,
): View {
  const next = Math.min(MAX_SCALE, Math.max(minScale(image, frame), scale));
  const ratio = next / view.scale;
  return clampView(
    { scale: next, x: px - (px - view.x) * ratio, y: py - (py - view.y) * ratio },
    image,
    frame,
  );
}
