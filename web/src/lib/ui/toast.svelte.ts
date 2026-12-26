// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import type { Tone } from "./types";

export interface ToastOptions {
  text: string;
  tone?: Tone;
  actionLabel?: string;
  onaction?: () => void;
  /** 0 keeps it until dismissed. Default: 0 for danger, warning and actions, else 6000. */
  durationMs?: number;
}

export interface ToastItem extends ToastOptions {
  id: number;
  tone: Tone;
}

let next = 0;
const timers = new Map<number, ReturnType<typeof setTimeout>>();

/** Live toasts, read by `Toaster`. */
export const toasts = $state<{ items: ToastItem[] }>({ items: [] });

export function dismissToast(id: number): void {
  clearTimeout(timers.get(id));
  timers.delete(id);
  toasts.items = toasts.items.filter((item) => item.id !== id);
}

/** Shows a message and returns a function that removes it. */
export function toast(options: ToastOptions): () => void {
  next += 1;
  const id = next;
  const tone = options.tone ?? "info";
  const sticky = tone === "danger" || tone === "warning" || options.actionLabel !== undefined;
  const duration = options.durationMs ?? (sticky ? 0 : 6000);
  toasts.items = [...toasts.items, { ...options, id, tone }];
  if (duration > 0) {
    timers.set(
      id,
      setTimeout(() => dismissToast(id), duration),
    );
  }
  return () => dismissToast(id);
}
