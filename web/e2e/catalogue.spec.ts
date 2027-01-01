// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
//
// Installs a plugin from the public catalogue, uses it and removes it again. It needs the internet, so it
// runs only with CATALOGUE=1; FERROSKYD and WEB_DIST choose the program and the pages of a release.
import { readFile } from "node:fs/promises";
import { expect, test } from "@playwright/test";
import { startDaemon, type Daemon } from "./daemon";

const SHOTS = process.env.SHOTS;

test.skip(!process.env.CATALOGUE, "needs the internet: set CATALOGUE=1");

test("Lucky Imaging comes from the catalogue, records and goes", async ({ page }) => {
  test.setTimeout(180_000);
  const daemon: Daemon = await startDaemon();
  const shot = async (name: string) => {
    if (SHOTS) await page.screenshot({ path: `${SHOTS}/${name}.png`, fullPage: true });
  };
  try {
    await daemon.api("PUT", "/devices/camera/connection", {});
    await page.setViewportSize({ width: 1280, height: 900 });
    await page.goto(`${daemon.url}/#/system/plugins`);
    await page.getByRole("button", { name: "Look for plugins and updates" }).click();
    const install = page.getByRole("button", { name: /^Install version .*: lucky-imaging$/ });
    await expect(install).toBeEnabled({ timeout: 30_000 });
    await shot("1-catalogue");
    await install.click();
    // Ferrosky names what the plugin may do before it installs anything.
    const question = page.getByRole("dialog", { name: /^Install Lucky imaging/ });
    await expect(question).toBeVisible({ timeout: 60_000 });
    await shot("1b-question");
    await question.getByRole("button", { name: /^Install/ }).click();
    await expect(page.getByText("Running", { exact: true })).toBeVisible({ timeout: 90_000 });
    await shot("2-installed");

    const plugin = await daemon.api<{ state: { state: string }; trust: string }>("GET", "/plugins/lucky-imaging");
    expect(plugin).toMatchObject({ state: { state: "running" }, trust: "catalog" });

    // The plugin has its own entry in the navigation, without a reload.
    await page.getByRole("navigation").getByRole("link", { name: "Lucky imaging", exact: true }).click();
    const panel = page.getByRole("region", { name: "Lucky imaging", exact: true }).filter({ hasText: "Start preview" });
    await panel.scrollIntoViewIfNeeded();
    await panel.getByLabel(/^Exposure/).fill("10");
    await panel.getByRole("button", { name: "Start preview" }).click();
    await expect(panel.getByRole("img", { name: /^Preview of the camera/ }).first()).toBeVisible({ timeout: 20_000 });
    await panel.getByLabel(/^Duration/).fill("3");
    await panel.getByRole("button", { name: "Start recording" }).click();
    type Status = { path?: string | null; writtenFrames?: number; text?: string };
    let status: Status = {};
    await expect(async () => {
      status = await daemon.api<Status>("GET", "/plugins/lucky-imaging/api/status");
      expect(status.writtenFrames ?? 0).toBeGreaterThan(0);
      expect(status.path ?? "").toMatch(/\.ser$/);
      // The header of a finished SER file.
      expect((await readFile(status.path ?? "")).subarray(0, 14).toString("latin1")).toBe("LUCAM-RECORDER");
    }).toPass({ timeout: 30_000 });
    console.log(`${status.writtenFrames} frames in ${status.path}`);
    await shot("3-recorded");

    await page.goto(`${daemon.url}/#/system/plugins`);
    await page.getByText("Details", { exact: true }).first().click();
    await page.getByRole("button", { name: /^Remove/ }).click();
    await page.getByRole("dialog").getByRole("button", { name: /^Remove/ }).click();
    await expect(page.getByText("No plugins yet")).toBeVisible({ timeout: 30_000 });
    await expect(install).toBeVisible();
    await shot("4-removed");
  } finally {
    await daemon.stop();
  }
});
