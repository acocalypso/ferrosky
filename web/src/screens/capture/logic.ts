// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// Settings, conversions and request ordering of the capture screen.

import type { Schemas } from "$core/api";

export type FrameType = Schemas["FrameTypeDto"];
export type CameraCaps = Schemas["CameraCapabilitiesDto"];
export type Summary = Schemas["ImageSummary"];

export const FRAME_TYPES: readonly FrameType[] = ["light", "dark", "flat", "bias", "snapshot"];
export const PRESETS_S: readonly number[] = [0.1, 1, 5, 30, 60, 120, 300];
/** The most frames one capture job accepts; "loop" asks for that many. */
export const MAX_COUNT = 10_000;

export interface Settings {
  exposureS: number;
  /** `null`: the profile's value, else the camera's current one. */
  gain: number | null;
  offset: number | null;
  binning: number | null;
  readoutMode: number | null;
  type: FrameType;
  /** Filter name; empty keeps the current filter. */
  filter: string;
  save: boolean;
  count: number;
  loop: boolean;
  targetName: string;
}

export const DEFAULTS: Settings = {
  exposureS: 1,
  gain: null,
  offset: null,
  binning: null,
  readoutMode: null,
  type: "light",
  filter: "",
  save: true,
  count: 1,
  loop: false,
  targetName: "",
};

const KEY = "ferrosky.capture";

const num = (value: unknown): number | null =>
  typeof value === "number" && Number.isFinite(value) ? value : null;

/** Stored or foreign data, field by field. */
export function parseSettings(text: string | null): Settings {
  let raw: Record<string, unknown> = {};
  try {
    const value: unknown = JSON.parse(text ?? "{}");
    if (typeof value === "object" && value !== null) raw = value as Record<string, unknown>;
  } catch {
    // Defaults.
  }
  return {
    exposureS: num(raw.exposureS) ?? DEFAULTS.exposureS,
    gain: num(raw.gain),
    offset: num(raw.offset),
    binning: num(raw.binning),
    readoutMode: num(raw.readoutMode),
    type: FRAME_TYPES.find((type) => type === raw.type) ?? DEFAULTS.type,
    filter: typeof raw.filter === "string" ? raw.filter : "",
    save: typeof raw.save === "boolean" ? raw.save : DEFAULTS.save,
    count: Math.min(MAX_COUNT, Math.max(1, Math.round(num(raw.count) ?? 1))),
    loop: raw.loop === true,
    targetName: typeof raw.targetName === "string" ? raw.targetName : "",
  };
}

export function loadSettings(): Settings {
  try {
    return parseSettings(localStorage.getItem(KEY));
  } catch {
    return { ...DEFAULTS };
  }
}

export function storeSettings(settings: Settings): void {
  try {
    localStorage.setItem(KEY, JSON.stringify(settings));
  } catch {
    // Not remembered.
  }
}

/** The camera section of the active profile. */
export function profileDefaults(settings: unknown): Partial<Settings> {
  const camera = (settings as { camera?: Record<string, unknown> } | null | undefined)?.camera;
  return {
    gain: num(camera?.gain),
    offset: num(camera?.offset),
    binning: num(camera?.binning),
    readoutMode: num(camera?.readoutMode),
  };
}

export function exposureRange(caps: CameraCaps): { min: number; max: number } {
  return { min: caps.exposureMinS, max: caps.exposureMaxS > 0 ? caps.exposureMaxS : 86_400 };
}

/**
 * The request for the daemon. Values this camera cannot take (left over from another one)
 * are replaced by "keep the camera's setting"; the exposure is limited to its range.
 */
export function captureRequest(
  settings: Settings,
  defaults: Partial<Settings>,
  caps: CameraCaps,
  filters: readonly string[],
): Schemas["CaptureRequest"] {
  const range = exposureRange(caps);
  const within = (value: number | null, c: Schemas["NumericCapsDto"]) =>
    c.canSet && value !== null && value >= c.min && value <= c.max ? Math.round(value) : null;
  const binning = settings.binning ?? defaults.binning ?? null;
  const mode = settings.readoutMode ?? defaults.readoutMode ?? null;
  return {
    exposureS: Math.min(range.max, Math.max(range.min, settings.exposureS)),
    type: settings.type,
    gain: within(settings.gain ?? defaults.gain ?? null, caps.gain),
    offset: within(settings.offset ?? defaults.offset ?? null, caps.offset),
    binning: binning !== null && caps.binningModes.includes(binning) ? binning : null,
    readoutMode: mode !== null && mode >= 0 && mode < caps.readoutModes.length ? mode : null,
    filter: filters.includes(settings.filter) ? settings.filter : null,
    save: settings.save,
    count: settings.loop ? MAX_COUNT : settings.count,
    targetName: settings.targetName.trim() || null,
  };
}

/** Preview width for a viewer of `cssWidth`: device pixels in steps, never above native. */
export function previewWidth(cssWidth: number, ratio: number, native: number): number {
  const wanted = Math.ceil((cssWidth * Math.min(ratio || 1, 3)) / 256) * 256;
  return Math.max(64, Math.min(native, Math.max(256, wanted)));
}

export interface Stretch {
  mode: "auto" | "none";
  /** `null`: the daemon's default. */
  targetMedian: number | null;
  shadowClipMad: number | null;
  linked: boolean | null;
}

export const STRETCH: Stretch = {
  mode: "auto",
  targetMedian: null,
  shadowClipMad: null,
  linked: null,
};

export function stretchQuery(width: number, stretch: Stretch): string {
  const query = new URLSearchParams({ width: String(width), stretch: stretch.mode });
  if (stretch.mode === "auto") {
    if (stretch.targetMedian !== null) query.set("targetMedian", String(stretch.targetMedian));
    if (stretch.shadowClipMad !== null) query.set("shadowClipMad", String(stretch.shadowClipMad));
    if (stretch.linked !== null) query.set("linked", String(stretch.linked));
  }
  return query.toString();
}

/** Only the answer to the newest request arrives; older requests are aborted. */
export function latest<T>(apply: (value: T) => void, fail: (error: unknown) => void) {
  let current: AbortController | null = null;
  return {
    run(load: (signal: AbortSignal) => Promise<T>): void {
      current?.abort();
      const controller = new AbortController();
      current = controller;
      load(controller.signal).then(
        (value) => {
          if (controller === current) apply(value);
        },
        (error: unknown) => {
          if (controller === current) fail(error);
        },
      );
    },
    cancel(): void {
      current?.abort();
      current = null;
    },
  };
}

/**
 * For a stream of frames: one request at a time, then the newest one that arrived meanwhile.
 * Aborting instead would never show anything on a slow link.
 */
export function pump<T>(
  load: (key: string, signal: AbortSignal) => Promise<T>,
  apply: (value: T) => void,
) {
  const controller = new AbortController();
  let next: string | null = null;
  let busy = false;
  async function drain(): Promise<void> {
    busy = true;
    while (next !== null && !controller.signal.aborted) {
      const key: string = next;
      next = null;
      try {
        const value = await load(key, controller.signal);
        if (!controller.signal.aborted) apply(value);
      } catch {
        // Superseded or gone: the next frame follows.
      }
    }
    busy = false;
  }
  return {
    push(key: string): void {
      next = key;
      if (!busy) void drain();
    },
    stop: () => controller.abort(),
  };
}

/** Newest page plus older pages, newest first, without duplicates and deleted images. */
export function mergeImages(
  first: readonly Summary[],
  older: readonly Summary[],
  removed: ReadonlySet<string>,
): Summary[] {
  const seen = new Set(removed);
  return [...first, ...older]
    .filter((image) => !seen.has(image.id) && seen.add(image.id))
    .sort((a, b) => Date.parse(b.capturedAt) - Date.parse(a.capturedAt));
}

/** Seconds left of an exposure, never more than its duration (the clocks may differ). */
export function remaining(
  exposure: Schemas["ExposureInfoDto"] | null | undefined,
  now: number,
): number | null {
  if (!exposure) return null;
  const left = (Date.parse(exposure.endsAt) - now) / 1000;
  return Number.isFinite(left) ? Math.min(exposure.durationS, Math.max(0, left)) : null;
}

export const REASONS: readonly string[] = [
  "too-few-stars",
  "no-match",
  "hfr",
  "geometry",
  "unreadable",
  "memory",
];

/** Frames of a live stack that were not used, by reason; reasons this client does not know count as "other". */
export function rejections(counts: Readonly<Record<string, number>> = {}): [reason: string, count: number][] {
  const sum = new Map<string, number>();
  for (const [given, count] of Object.entries(counts)) {
    const reason = REASONS.includes(given) ? given : "other";
    sum.set(reason, (sum.get(reason) ?? 0) + count);
  }
  return [...sum];
}
