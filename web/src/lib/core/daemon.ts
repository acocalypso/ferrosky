// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// Which daemon this page talks to (its own origin unless an app sets another) and the storage
// shared by the address and the token.

const URL_KEY = "ferrosky.daemon";

/** The mobile app: the page comes with the app, so its own origin is no daemon. */
export const IN_APP = import.meta.env.MODE === "app";
const DEFAULT_PORT = "7420";

/** `localStorage` with a memory fallback for private modes that throw. */
const memory = new Map<string, string>();

export function loadSetting(key: string): string | null {
  try {
    return localStorage.getItem(key) ?? memory.get(key) ?? null;
  } catch {
    return memory.get(key) ?? null;
  }
}

export function storeSetting(key: string, value: string | null): void {
  if (value === null) memory.delete(key);
  else memory.set(key, value);
  try {
    if (value === null) localStorage.removeItem(key);
    else localStorage.setItem(key, value);
  } catch {
    // Kept in memory for this page only.
  }
}

/** Canonical form without `/api/v1`; throws `TypeError` for anything but http(s). */
function normalize(url: string): string {
  const parsed = new URL(url.trim());
  if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
    throw new TypeError("the daemon address must start with http:// or https://");
  }
  const path = parsed.pathname.replace(/\/+$/, "").replace(/\/api\/v1$/, "");
  return parsed.origin + path;
}

/**
 * What a user types or pastes: `host`, `host:port`, an address, or the web link of a pairing
 * dialog (`http://host:7420/#pair=...`). Without a scheme it is `http` on Ferrosky's port.
 */
export function parseAddress(input: string): { url: string; pair: string | null } {
  const text = input.trim();
  const bare = !/^[a-z][a-z0-9+.-]*:\/\//i.test(text);
  const parsed = new URL(bare ? `http://${text}` : text);
  if (parsed.hostname === "") throw new TypeError("the address has no host");
  if (bare && parsed.port === "" && !/:80(\/|$)/.test(text)) parsed.port = DEFAULT_PORT;
  const pair = parsed.hash.startsWith("#pair=") ? decodeURIComponent(parsed.hash.slice(6)) : null;
  return { url: normalize(parsed.href), pair };
}

/** False until the app knows a daemon. */
export function hasDaemon(): boolean {
  return !IN_APP || loadSetting(URL_KEY) !== null;
}

const listeners = new Set<() => void>();

/** Base URL of the daemon, without a trailing slash. */
export function daemonUrl(): string {
  const saved = loadSetting(URL_KEY);
  if (saved !== null) {
    try {
      return normalize(saved);
    } catch {
      // A damaged entry means the page origin.
    }
  }
  return globalThis.location.origin;
}

/** Use another daemon; `null` returns to the page origin. */
export function setDaemonUrl(url: string | null): void {
  const before = daemonUrl();
  storeSetting(URL_KEY, url === null ? null : normalize(url));
  if (daemonUrl() !== before) for (const listener of listeners) listener();
}

export function onDaemonChange(listener: () => void): () => void {
  listeners.add(listener);
  return () => void listeners.delete(listener);
}

/** Base URL of the REST API. */
export function apiBase(): string {
  return `${daemonUrl()}/api/v1`;
}
