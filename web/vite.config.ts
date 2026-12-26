// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
import { fileURLToPath } from "node:url";
import { svelte } from "@sveltejs/vite-plugin-svelte";
import { defineConfig } from "vitest/config";

const daemon = process.env.FERROSKY_URL ?? "http://127.0.0.1:7431";
const dir = (path: string) => fileURLToPath(new URL(path, import.meta.url));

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

export default defineConfig(({ mode }) => ({
  // The mobile app (`--mode app`) talks to the daemon the user chooses, not to its own origin.
  plugins: [svelte(), contentPolicy(mode === "app" ? "'self' http: https: ws: wss:" : "'self'")],
  base: "./",
  resolve: {
    alias: { $core: dir("./src/lib/core"), $ui: dir("./src/lib/ui") },
    // Component tests need Svelte's browser build in jsdom.
    ...(mode === "test" ? { conditions: ["browser"] } : {}),
  },
  build: { target: "es2022", sourcemap: false, license: { fileName: "licenses.md" } },
  server: { port: 5180, strictPort: true, proxy: { "/api": { target: daemon, ws: true } } },
  test: { environment: "jsdom", include: ["src/**/*.test.ts"] },
}));
