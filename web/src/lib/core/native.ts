// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// What only the mobile app can do. Its shell (Capacitor) puts a bridge into the page; in a browser
// there is none.

interface Bridge {
  getPlatform(): string;
  nativePromise<T>(plugin: string, method: string, options?: object): Promise<T>;
}

function bridge(): Bridge | null {
  return (globalThis as { Capacitor?: Bridge }).Capacitor ?? null;
}

/** A daemon found in the local network. */
export interface FoundDaemon {
  /** Instance name, or the service name when the daemon does not tell. */
  name: string;
  url: string;
}

interface Service {
  name: string;
  port: number;
  hosts?: string[];
  txt?: Record<string, string>;
}

const usable = (host: string) => !/^fe80:/i.test(host);

/** Turns discovered services into daemon addresses, each once and sorted by name. */
export function toDaemons(services: readonly Service[]): FoundDaemon[] {
  const found = new Map<string, FoundDaemon>();
  for (const service of services) {
    // A link-local IPv6 address needs a zone, which a URL cannot carry.
    const hosts = (service.hosts ?? []).filter(usable);
    const host = hosts.find((h) => !h.includes(":")) ?? hosts[0];
    if (host === undefined || service.port <= 0) continue;
    const scheme = service.txt?.tls === "true" ? "https" : "http";
    const url = `${scheme}://${host.includes(":") ? `[${host}]` : host}:${service.port}`;
    found.set(service.txt?.id ?? url, { name: service.txt?.instance ?? service.name, url });
  }
  return [...found.values()].sort((a, b) => a.name.localeCompare(b.name) || a.url.localeCompare(b.url));
}

/** Android 17 asks before an app may use the local network. True when it may. */
export async function allowLocalNetwork(): Promise<boolean> {
  const native = bridge();
  if (native?.getPlatform() !== "android") return true;
  return (await native.nativePromise<{ granted: boolean }>("LocalNetwork", "request")).granted;
}

/** Read a secret from the phone's key store. Rejects when the shell has none. */
export async function readSecret(name: string): Promise<string | null> {
  const native = bridge();
  if (!native) throw new Error("not in the app");
  return (await native.nativePromise<{ value: string | null }>("Secrets", "get", { name })).value;
}

/** Write a secret to the phone's key store; `null` removes it. */
export async function writeSecret(name: string, value: string | null): Promise<void> {
  const native = bridge();
  if (!native) throw new Error("not in the app");
  await native.nativePromise("Secrets", "set", value === null ? { name } : { name, value });
}

/** Search the local network for daemons (a few seconds). */
export async function findDaemons(): Promise<FoundDaemon[]> {
  const native = bridge();
  if (!native) return [];
  const answer = await native.nativePromise<{ error: boolean; errorMessage: string | null; services: Service[] }>(
    "mDNS",
    "discover",
    { type: "_ferrosky._tcp.", timeout: 4000 },
  );
  if (answer.error) throw new Error(answer.errorMessage ?? "discovery failed");
  return toDaemons(answer.services);
}
