// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

export type DecimalSeparator = "." | ",";

/** Parses a number typed with a decimal comma or point. `null` when it is not one number. */
export function parseNumber(text: string): number | null {
  const normal = text.trim().replace("\u2212", "-").replace(",", ".");
  if (!/^[+-]?(\d+(\.\d*)?|\.\d+)$/.test(normal)) return null;
  const value = Number(normal);
  return Number.isFinite(value) ? value : null;
}

/** Formats a number for editing, without grouping separators. */
export function formatNumber(
  value: number | null | undefined,
  decimals: number | undefined,
  separator: DecimalSeparator,
): string {
  if (value === null || value === undefined || !Number.isFinite(value)) return "";
  const text = decimals === undefined ? String(value) : value.toFixed(decimals);
  return text.replace(".", separator);
}

/** The separator of the page language (`<html lang>`). */
export function pageSeparator(): DecimalSeparator {
  const parts = new Intl.NumberFormat(document.documentElement.lang || "en").formatToParts(1.5);
  return parts.some((part) => part.type === "decimal" && part.value === ",") ? "," : ".";
}
