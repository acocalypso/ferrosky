// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import type { IconName } from "./icons";

export type ButtonVariant = "primary" | "secondary" | "danger" | "ghost";
export type Tone = "neutral" | "info" | "success" | "warning" | "danger" | "attention";

export interface SelectOption {
  value: string;
  label: string;
  disabled?: boolean;
}

export interface SegmentOption {
  value: string;
  label: string;
  icon?: IconName;
  disabled?: boolean;
}

export interface TabItem {
  id: string;
  label: string;
  icon?: IconName;
  disabled?: boolean;
}

export type Direction = "north" | "south" | "east" | "west";
export type DirectionLabels = Record<Direction, string>;

export interface ChartSeries {
  label: string;
  /** One value per x position; `null` leaves a gap. */
  values: ReadonlyArray<number | null>;
}

export interface HistogramMarker {
  /** Position along the x axis, 0 to 1. */
  position: number;
  label: string;
}

export interface ImageLabels {
  zoomIn: string;
  zoomOut: string;
  fit: string;
  actualSize: string;
}

export type ImageSource = Blob | ImageBitmap | HTMLImageElement | HTMLCanvasElement;

/** The view handed to the `ImageView` overlay; overlay content is placed in image pixels. */
export interface OverlayView {
  /** CSS pixels per image pixel. Divide a marker's stroke or size by it to keep it constant. */
  scale: number;
  width: number;
  height: number;
}
