// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// New pages for the mobile app. A release carries them as `ferrosky-app-<version>-shell<n>.zip`,
// where n is the oldest installed shell (the native part) that can show them. A new shell comes
// from the store. GitHub names the SHA-256 of every file; the updater plugin checks the download
// against it and goes back to the old pages when the new ones do not report that they started.

import { loadSetting, storeSetting } from "./daemon";
import { listenNative, native } from "./native";

const RELEASES = "https://api.github.com/repos/acocalypso/ferrosky/releases?per_page=30";
const CHANNEL_KEY = "ferrosky.appChannel";

export type Channel = "stable" | "beta";

export interface AppVersion {
  version: string;
  url: string;
  sha256: string;
  size: number;
  published: string;
  notes: string;
  /** The oldest shell that can show these pages. */
  shell: number;
}

export interface Release {
  draft: boolean;
  prerelease: boolean;
  published_at: string | null;
  body: string | null;
  assets: { name: string; size: number; digest?: string | null; browser_download_url: string }[];
}

/** Positive when `a` is newer. Versions are three numbers. */
export function compareVersions(a: string, b: string): number {
  const [x, y] = [a, b].map((v) => v.split(".").map(Number));
  for (let i = 0; i < 3; i++) {
    const difference = (x?.[i] ?? 0) - (y?.[i] ?? 0);
    if (difference !== 0) return difference;
  }
  return 0;
}

/** The newest pages of a channel. Beta includes the stable ones. */
export function newest(releases: readonly Release[], channel: Channel): AppVersion | null {
  const found: AppVersion[] = [];
  for (const release of releases) {
    if (release.draft || (release.prerelease && channel === "stable")) continue;
    for (const asset of release.assets) {
      const name = /^ferrosky-app-(\d+\.\d+\.\d+)-shell(\d+)\.zip$/.exec(asset.name);
      const digest = /^sha256:([0-9a-f]{64})$/.exec(asset.digest ?? "");
      // Without a checksum nothing is installed.
      if (!name || !digest) continue;
      found.push({
        version: name[1]!,
        shell: Number(name[2]),
        sha256: digest[1]!,
        url: asset.browser_download_url,
        size: asset.size,
        published: release.published_at ?? "",
        notes: release.body ?? "",
      });
    }
  }
  return found.sort((a, b) => compareVersions(b.version, a.version))[0] ?? null;
}

export function loadChannel(): Channel {
  const saved = loadSetting(CHANNEL_KEY);
  if (saved === "stable") return saved;
  // Versions up to 0.2.36 stored "test". Before 1.0 every version is a beta.
  return saved === "beta" || saved === "test" || __APP_VERSION__.startsWith("0.") ? "beta" : "stable";
}

export function storeChannel(channel: Channel): void {
  storeSetting(CHANNEL_KEY, channel);
}

/** Ask GitHub for the newest pages. Sends nothing about the user or the equipment. */
export async function findUpdate(channel: Channel, signal?: AbortSignal): Promise<AppVersion | null> {
  const answer = await fetch(RELEASES, {
    headers: { Accept: "application/vnd.github+json" },
    credentials: "omit",
    ...(signal ? { signal } : {}),
  });
  if (!answer.ok) throw new Error(`GitHub: ${answer.status}`);
  return newest((await answer.json()) as Release[], channel);
}

const LOOKED_KEY = "ferrosky.appUpdateLooked";
const PAUSE = 60 * 60 * 1000;

/** At most once an hour: a newer version of the app that this shell can show. */
export async function quietLook(signal?: AbortSignal, now = Date.now()): Promise<string | null> {
  const [at, version] = (loadSetting(LOOKED_KEY) ?? "").split(" ");
  let known = version ?? "";
  if (!at || Math.abs(now - Number(at)) >= PAUSE) {
    const [found, shell] = await Promise.all([findUpdate(loadChannel(), signal), shellNumber()]);
    known = found && found.shell <= shell ? found.version : "";
    storeSetting(LOOKED_KEY, `${now} ${known}`);
  }
  return known && compareVersions(known, __APP_VERSION__) > 0 ? known : null;
}

/** The major number of the native version. */
export async function shellNumber(): Promise<number> {
  const { version } = await native<{ version: string }>("CapacitorUpdater", "getBuiltinVersion");
  return Number.parseInt(version, 10);
}

/** Download, check and start other pages. The app then loads again. */
export async function install(update: AppVersion, onprogress: (fraction: number) => void): Promise<void> {
  interface Event {
    type: string;
    data: { percent?: number };
  }
  const stop = listenNative<Event>("CapacitorUpdater", "updaterEvent", ({ type, data }) => {
    if (type === "download" && data.percent !== undefined) onprogress(data.percent / 100);
  });
  try {
    const { id } = await native<{ id: string }>("CapacitorUpdater", "download", {
      url: update.url,
      version: update.version,
      checksum: update.sha256,
    });
    await native("CapacitorUpdater", "set", { id });
  } finally {
    stop();
  }
}

/** Tell the shell that these pages work. Without this call it goes back to the old ones. */
export async function reportStarted(): Promise<void> {
  await native("CapacitorUpdater", "notifyAppReady");
}
