// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

/** Clocks may differ this much before the page says so. */
const LIMIT_S = 60;

/** Daemon minus this device in seconds; 0 when the difference does not matter. */
export function clockSkew(utc: string, before: number, after: number): number {
  const skew = (Date.parse(utc) - (before + after) / 2) / 1000;
  return Math.abs(skew) > LIMIT_S ? skew : 0;
}

/** The size of a difference in its largest unit. */
export function skewText(seconds: number, t: (key: string, args: { n: number }) => string): string {
  const minutes = Math.abs(seconds) / 60;
  if (minutes < 90) return t("shell.skewMinutes", { n: Math.round(minutes) });
  if (minutes < 36 * 60) return t("shell.skewHours", { n: Math.round(minutes / 60) });
  return t("shell.skewDays", { n: Math.round(minutes / 1440) });
}
