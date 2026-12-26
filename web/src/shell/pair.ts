// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// A `#pair=<link>` address carries a one-time secret. It is taken out of the address and the
// history on import, before any request is made.

const PREFIX = "#pair=";
let link: string | null = null;
let listener: () => void = () => {};

function capture(): void {
  const { hash, pathname, search } = globalThis.location;
  if (!hash.startsWith(PREFIX)) return;
  const raw = hash.slice(PREFIX.length);
  history.replaceState(history.state, "", pathname + search);
  try {
    link = decodeURIComponent(raw);
  } catch {
    link = raw;
  }
  listener();
}

capture();
globalThis.addEventListener("hashchange", capture);

/** The pending link, handed out once. */
export function takePairLink(): string | null {
  const taken = link;
  link = null;
  return taken || null;
}

/** Called when a link arrives while the page is open. */
export function onPairLink(handler: () => void): void {
  listener = handler;
}
