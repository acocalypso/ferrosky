// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// The access token. A browser keeps it in `localStorage`; the app keeps it in the phone's key
// store and holds a copy in memory, because the key store answers only asynchronously.

import { loadSetting, storeSetting } from "./daemon";
import { readSecret, writeSecret } from "./native";

const TOKEN_KEY = "ferrosky.token";

/** True once the key store has answered: from then on nothing goes to `localStorage`. */
let secure = false;
let held: string | null = null;
/** Writes run one after the other, so that the last one wins. */
let writes: Promise<void> = Promise.resolve();

export function loadToken(): string | null {
  return secure ? held : loadSetting(TOKEN_KEY);
}

export function storeToken(value: string | null): void {
  if (!secure) {
    storeSetting(TOKEN_KEY, value);
    return;
  }
  held = value;
  // A failed write only means pairing again after the next start.
  writes = writes.then(() => writeSecret(TOKEN_KEY, value)).catch(() => {});
}

/** App only, before the session starts: take the token from the key store. */
export async function openSecrets(): Promise<void> {
  try {
    held = await readSecret(TOKEN_KEY);
    const old = loadSetting(TOKEN_KEY);
    if (held === null && old !== null) {
      await writeSecret(TOKEN_KEY, old);
      held = old;
    }
    secure = true;
    storeSetting(TOKEN_KEY, null);
  } catch {
    // No key store: the token stays in the app's own storage.
  }
}
