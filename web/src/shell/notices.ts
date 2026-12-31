// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { loadSetting, storeSetting } from "$core/daemon";

const KEY = "ferrosky.insecure-seen";
/** Addresses change with the network; old ones are dropped. */
const KEPT = 20;

function seen(): string[] {
  try {
    const stored: unknown = JSON.parse(loadSetting(KEY) ?? "[]");
    return Array.isArray(stored) ? stored.filter((entry) => typeof entry === "string") : [];
  } catch {
    return [];
  }
}

/** Whether the user closed the notice about the unencrypted connection to this Ferrosky. */
export function insecureSeen(address: string): boolean {
  return seen().includes(address);
}

/** Keeps the notice closed for this Ferrosky; another address shows it again. */
export function closeInsecure(address: string): void {
  storeSetting(KEY, JSON.stringify([address, ...seen().filter((entry) => entry !== address)].slice(0, KEPT)));
}
