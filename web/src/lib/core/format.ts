// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// Locale aware, `null` safe formatting.

import { locale } from "./i18n.svelte";

/** Shown for a missing value. */
export const DASH = "—";

type Value = number | null | undefined;

function known(value: Value): value is number {
  return typeof value === "number" && Number.isFinite(value);
}

const pad = (n: number) => String(n).padStart(2, "0");

/** A number with a fixed count of decimals (default: up to 2). */
export function formatNumber(value: Value, digits?: number): string {
  if (!known(value)) return DASH;
  const text = new Intl.NumberFormat(
    locale.current,
    digits === undefined
      ? { maximumFractionDigits: 2 }
      : { minimumFractionDigits: digits, maximumFractionDigits: digits },
  ).format(value);
  // A tiny negative value rounds to zero, which has no sign.
  return value < 0 && !/[1-9]/.test(text) ? text.replace("-", "") : text;
}

/** Right ascension in degrees as `05h 35m 17.3s`. */
export function formatRa(raDeg: Value): string {
  if (!known(raDeg)) return DASH;
  // Round once, in tenths of a second of time, so carries reach minutes and hours.
  const day = 24 * 36_000;
  const tenths = ((Math.round(raDeg * 2400) % day) + day) % day;
  const h = Math.floor(tenths / 36_000);
  const m = Math.floor(tenths / 600) % 60;
  const s = formatNumber((tenths % 600) / 10, 1);
  return `${pad(h)}h ${pad(m)}m ${(tenths % 600) < 100 ? "0" : ""}${s}s`;
}

/** Declination in degrees as `-05° 23' 28"`. */
export function formatDec(decDeg: Value): string {
  if (!known(decDeg)) return DASH;
  const total = Math.round(Math.abs(decDeg) * 3600);
  const sign = decDeg < 0 && total > 0 ? "-" : "+";
  return `${sign}${pad(Math.floor(total / 3600))}° ${pad(Math.floor(total / 60) % 60)}′ ${pad(total % 60)}″`;
}

/** Seconds as `0.5 s`, `42 s`, `3 min 05 s` or `2 h 07 min`. */
export function formatDuration(seconds: Value): string {
  if (!known(seconds) || seconds < 0) return DASH;
  if (seconds < 9.95) return `${formatNumber(Math.round(seconds * 10) / 10)} s`;
  const total = Math.round(seconds);
  if (total < 60) return `${total} s`;
  if (total < 3600) return `${Math.floor(total / 60)} min ${pad(total % 60)} s`;
  const minutes = Math.round(total / 60);
  return `${Math.floor(minutes / 60)} h ${pad(minutes % 60)} min`;
}

function date(iso: string | null | undefined, options: Intl.DateTimeFormatOptions, zone?: string | null): string {
  const time = iso ? new Date(iso) : null;
  if (!time || Number.isNaN(time.getTime())) return DASH;
  try {
    return new Intl.DateTimeFormat(locale.current, {
      ...options,
      ...(zone ? { timeZone: zone } : {}),
    }).format(time);
  } catch {
    // An unknown zone name falls back to the browser's zone.
    return new Intl.DateTimeFormat(locale.current, options).format(time);
  }
}

/** Time of day, in `zone` (IANA name of the site) or the browser's zone. */
export function formatTime(iso: string | null | undefined, zone?: string | null): string {
  return date(iso, { hour: "2-digit", minute: "2-digit", second: "2-digit" }, zone);
}

/** Date and time, in `zone` or the browser's zone. */
export function formatDateTime(iso: string | null | undefined, zone?: string | null): string {
  return date(iso, { dateStyle: "medium", timeStyle: "short" }, zone);
}

const UNITS = ["B", "KiB", "MiB", "GiB", "TiB"];

/** A byte count with binary units. */
export function formatBytes(bytes: Value): string {
  if (!known(bytes) || bytes < 0) return DASH;
  let value = bytes;
  let unit = 0;
  while (value >= 1023.95 && unit < UNITS.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${formatNumber(Math.round(value * 10) / 10)} ${UNITS[unit]}`;
}
