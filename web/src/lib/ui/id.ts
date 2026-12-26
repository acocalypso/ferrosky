// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

let next = 0;

/** A document-unique id for label and description wiring. */
export function uid(prefix: string): string {
  next += 1;
  return `fs-${prefix}-${next}`;
}
