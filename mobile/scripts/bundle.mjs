// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// Packs the built pages (`www`) for the update of the app: `ferrosky-app-<version>-shell<n>.zip`.
// n is the major number of the native projects. Raise it in both when new pages need new native code.

import { readFileSync, readdirSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { zipSync } from "fflate";

const file = (path) => fileURLToPath(new URL(`../${path}`, import.meta.url));
const find = (path, pattern) => {
  const all = new Set([...readFileSync(file(path), "utf8").matchAll(pattern)].map((match) => match[1]));
  if (all.size !== 1) throw new Error(`${path}: expected one value, found ${[...all].join(", ") || "none"}`);
  return [...all][0];
};

const version = find("../Cargo.toml", /^version = "(.+)"/gm);
const android = find("android/app/build.gradle", /versionName "(\d+)\./g);
const ios = find("ios/App/App.xcodeproj/project.pbxproj", /MARKETING_VERSION = (\d+)\./g);
if (android !== ios) throw new Error(`Android has shell ${android}, iOS has shell ${ios}`);

// Android installs an update only when its number grows: 0.2.58 is 2058.
const [major, minor, patch] = version.split(".").map(Number);
const code = String(major * 1_000_000 + minor * 1000 + patch);
const gradle = {
  versionCode: find("android/app/build.gradle", /versionCode (\d+)/g),
  versionName: find("android/app/build.gradle", /versionName "(.+)"/g),
};
if (gradle.versionCode !== code || gradle.versionName !== `${android}.0.${code}`)
  throw new Error(
    `build.gradle has ${gradle.versionCode} and ${gradle.versionName}, ${version} needs ${code} and ${android}.0.${code}`,
  );

// The updater refuses pages below the native version unless told that both are counted apart.
const { plugins } = JSON.parse(readFileSync(file("capacitor.config.json"), "utf8"));
if (plugins.CapacitorUpdater.builtinMinimum !== false) throw new Error("the app could not install its updates");

// A fixed time and order: the same pages give the same file.
const mtime = new Date(2026, 0, 1);
const files = {};
for (const entry of readdirSync(file("www"), { recursive: true, withFileTypes: true }).sort((a, b) =>
  `${a.parentPath}/${a.name}` < `${b.parentPath}/${b.name}` ? -1 : 1,
)) {
  if (!entry.isFile()) continue;
  const path = `${entry.parentPath}/${entry.name}`.replaceAll("\\", "/");
  // Written by the native projects when they start.
  if (/^cordova(_plugins)?\.js$/.test(entry.name)) continue;
  files[path.slice(file("www").length + 1)] = [readFileSync(path), { mtime }];
}
if (!files["index.html"]) throw new Error("www has no index.html: run npm run web first");

const name = `ferrosky-app-${version}-shell${android}.zip`;
writeFileSync(file(name), zipSync(files, { level: 9 }));
console.log(name);
