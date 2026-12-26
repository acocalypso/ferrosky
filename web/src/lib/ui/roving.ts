// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

/**
 * The index an arrow, Home or End key moves to among items where some are disabled.
 * `null` when the key is not a navigation key or nothing else is enabled.
 */
export function moveIndex(
  key: string,
  current: number,
  enabled: ReadonlyArray<boolean>,
): number | null {
  const count = enabled.length;
  const forward = key === "ArrowRight" || key === "ArrowDown" || key === "Home";
  const backward = key === "ArrowLeft" || key === "ArrowUp" || key === "End";
  if (!forward && !backward) return null;
  let index = key === "Home" ? -1 : key === "End" ? count : current;
  for (let step = 0; step < count; step += 1) {
    index = (index + (forward ? 1 : -1) + count) % count;
    if (enabled[index]) return index;
  }
  return null;
}
