// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
import { appendFileSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { svelte } from "@sveltejs/vite-plugin-svelte";
import { defineConfig } from "vitest/config";

const daemon = process.env.FERROSKY_URL ?? "http://127.0.0.1:7431";
const dir = (path: string) => fileURLToPath(new URL(path, import.meta.url));

const version = /^version = "(.+)"/m.exec(readFileSync(dir("../Cargo.toml"), "utf8"))?.[1];

// What the built page may load. The daemon adds `frame-ancestors`, which only works as a header.
// Svelte sets inline styles; images from the daemon are shown as blobs.
const policy = (connect: string) => [
  "default-src 'none'",
  "script-src 'self'",
  "style-src 'self' 'unsafe-inline'",
  "img-src 'self' blob: data:",
  "font-src 'self'",
  `connect-src ${connect}`,
  "manifest-src 'self'",
  "base-uri 'none'",
  "form-action 'none'",
].join("; ");
const contentPolicy = (connect: string) => ({
  name: "ferrosky-content-policy",
  apply: "build" as const,
  transformIndexHtml: () => [
    {
      tag: "meta",
      attrs: { "http-equiv": "Content-Security-Policy", content: policy(connect) },
      injectTo: "head-prepend" as const,
    },
  ],
});

/**
 * Adapts the sky atlas at build time, without a changed copy of it:
 * - Its survey and landscape pictures go through the API client, because the daemon wants the
 *   token in a header. The import shadows the `fetch` and `Image` of the one module that loads.
 * - The comet table (400 KB) is loaded separately, when the map is up.
 * - While the map moves with a mouse, the Milky Way is computed 128 instead of 384 pixels wide,
 *   as it already is on a phone. It took three quarters of each picture.
 */
const atlas = () => ({
  name: "ferrosky-atlas",
  enforce: "pre" as const,
  transform(code: string, id: string) {
    const file = id.replaceAll("\\", "/").split("?", 1)[0] ?? "";
    if (file.endsWith("/celestia-atlas/src/public-api.js")) {
      const bridge = JSON.stringify(dir("./src/screens/atlas/bridge.ts").replaceAll("\\", "/"));
      return { code: `import { atlasFetch as fetch, AtlasImage as Image } from ${bridge};${code}`, map: null };
    }
    if (file.endsWith("/celestia-atlas/src/core/landscape.js")) {
      const coarser = code.replace("interactive ? 384 : 1024", "interactive ? 128 : 1024");
      if (coarser === code) throw new Error("the raster width of the atlas is somewhere else now");
      return { code: coarser, map: null };
    }
    if (file.endsWith("/celestia-atlas/data/comets.js")) {
      return { code: "export default { meta: {}, objects: [] };", map: null };
    }
    return null;
  },
});

/** The atlas carries Astronomy Engine as a file, so the licence list of the packages misses it. */
const vendoredLicence = () => ({
  name: "ferrosky-vendored-licence",
  apply: "build" as const,
  enforce: "post" as const,
  writeBundle(output: { dir?: string | undefined }) {
    const file = "./node_modules/@acocalypso/celestia-atlas/vendor/astronomy-engine-2.1.19.esm.js";
    const notice = /MIT License[\s\S]*?SOFTWARE\.\n(?=\*\/)/.exec(readFileSync(dir(file), "utf8").replaceAll("\r\n", "\n"))?.[0];
    if (!notice) throw new Error(`no licence notice in ${file}`);
    appendFileSync(`${output.dir}/licenses.md`, `\n## Astronomy Engine - 2.1.19 (MIT)\n\n${notice.replaceAll(/^ {4}/gm, "")}`);
  },
});

export default defineConfig(({ mode }) => ({
  // The mobile app (`--mode app`) talks to the daemon the user chooses, not to its own origin.
  plugins: [atlas(), svelte(), contentPolicy(mode === "app" ? "'self' http: https: ws: wss:" : "'self'"), vendoredLicence()],
  base: "./",
  define: { __APP_VERSION__: JSON.stringify(version) },
  resolve: {
    alias: { $core: dir("./src/lib/core"), $ui: dir("./src/lib/ui") },
    // Component tests need Svelte's browser build in jsdom.
    ...(mode === "test" ? { conditions: ["browser"] } : {}),
  },
  build: { target: "es2022", sourcemap: false, license: { fileName: "licenses.md" } },
  // Prebundling would pass by the plugin above.
  optimizeDeps: { exclude: ["@acocalypso/celestia-atlas"] },
  server: { port: 5180, strictPort: true, proxy: { "/api": { target: daemon, ws: true } } },
  test: { environment: "jsdom", include: ["src/**/*.test.ts"], server: { deps: { inline: [/celestia-atlas/] } } },
}));
