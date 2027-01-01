// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
//
// End-to-end tests against a real daemon (see e2e/daemon.ts). Run `npm run build` first.
import { defineConfig } from "@playwright/test";

export default defineConfig({
  testDir: "./e2e",
  timeout: 60_000,
  fullyParallel: false,
  workers: 2,
  reporter: "list",
  outputDir: process.env.PLAYWRIGHT_OUTPUT ?? "node_modules/.cache/playwright",
  use: { channel: process.env.PLAYWRIGHT_CHANNEL ?? "chrome", trace: "retain-on-failure" },
});
