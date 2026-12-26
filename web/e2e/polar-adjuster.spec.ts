// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
//
// The motorized polar adjuster against the simulator of a real daemon.
import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Page } from "@playwright/test";
import type { Schemas } from "../src/lib/core/api";
import { startDaemon, type Daemon } from "./daemon";
import { settled } from "./settled";

let daemon: Daemon;

test.beforeAll(async () => {
  daemon = await startDaemon();
  await daemon.api("PUT", "/devices/mount/connection", {});
});
test.afterAll(async () => daemon?.stop());

const button = (page: Page, name: string) => page.locator("main").getByRole("button", { name, exact: true });

test("polar adjuster: set up, connect, move by hand, stop, disconnect", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto(`${daemon.url}/#/polar`);
  await button(page, "Set up a polar adjuster").click();
  await page.locator("main").getByRole("button", { name: /^Device/ }).click();
  await page.getByRole("option", { name: "Simulator" }).click();
  await button(page, "Save and connect").click();
  await expect(page.getByText("Simulator: connected, at rest")).toBeVisible();

  // Slow enough to be stopped on the way.
  const { kind, address, settings } = await daemon.api<Schemas["PolarAdjusterDto"]>("GET", "/polar-alignment/adjuster");
  if (!settings) throw new Error("the simulator has settings");
  settings.azimuth.speed = 70;
  await daemon.api("PUT", "/polar-alignment/adjuster", { kind, address, settings });
  await page.getByRole("radio", { name: "5′" }).click();
  await button(page, "Azimuth +5′").click();
  await expect(page.getByText("Simulator: moving")).toBeVisible();
  await expect(button(page, "Altitude +5′")).toHaveAttribute("aria-disabled", "true");
  await button(page, "Stop the motors").click();
  await expect(page.getByText("Simulator: connected, at rest")).toBeVisible();
  await expect(button(page, "Stop the motors")).toBeHidden();

  for (const theme of ["dark", "night"]) {
    for (const size of [
      { width: 390, height: 844 },
      { width: 1900, height: 1000 },
    ]) {
      await page.setViewportSize(size);
      await page.evaluate((value) => localStorage.setItem("ferrosky.theme", value), theme);
      await page.reload();
      await expect(button(page, "Disconnect")).toBeVisible();
      expect(
        await page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth + 1),
      ).toBe(true);
      await settled(page);
      const result = await new AxeBuilder({ page }).analyze();
      expect(result.violations.filter((v) => v.impact === "serious" || v.impact === "critical")).toEqual([]);
    }
  }

  await button(page, "Disconnect").click();
  await expect(page.getByText("Simulator: not connected")).toBeVisible();
});
