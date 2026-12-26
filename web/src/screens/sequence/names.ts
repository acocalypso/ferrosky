// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// Item names and the short text of an item's settings.

import { formatDuration, formatNumber } from "$core/format";
import { t } from "$core/i18n.svelte";
import { isExposure, numberParam, textParam, type Node } from "./model";

/** Our text for a kind, else the daemon's name (plugins), else the kind itself. */
export function kindName(kind: string, displayNames: ReadonlyMap<string, string>): string {
  const key = `sequence.kind.${kind}`;
  const text = t(key);
  return text === key ? (displayNames.get(kind) ?? kind) : text;
}

/** `M 42`, or `40 × 2 min · Filter L · Gain 100`. */
export function summary(node: Node): string {
  const kind = node.kind ?? "";
  const parts: string[] = [];
  const name = textParam(node, "name");
  if (name) parts.push(name);
  const exposure = numberParam(node, "exposureS");
  const count = numberParam(node, "count");
  if (exposure !== null) {
    const time = formatDuration(exposure);
    parts.push(isExposure(kind) && count !== null ? `${formatNumber(count)} × ${time}` : time);
  } else if (count !== null) parts.push(`${formatNumber(count)} ×`);
  const filter = textParam(node, "filter");
  if (filter) parts.push(filter);
  const gain = numberParam(node, "gain");
  if (gain !== null) parts.push(`Gain ${formatNumber(gain)}`);
  const duration = numberParam(node, "durationS");
  if (duration !== null) parts.push(formatDuration(duration));
  const time = textParam(node, "time");
  if (time) parts.push(time);
  const altitude = numberParam(node, "altitudeDeg");
  if (altitude !== null) parts.push(`${formatNumber(altitude)}°`);
  const cooling = numberParam(node, "targetC");
  if (cooling !== null) parts.push(`${formatNumber(cooling)} °C`);
  return parts.join(", ");
}
