// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
//
// Two cameras on one mount, set up in the web interface alone: a second instance, the group, and
// the way from one instance to the other without a new sign-in.
import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Page } from "@playwright/test";
import { startDaemon, type Daemon } from "./daemon";
import { settled } from "./settled";

const SHOTS = process.env.SHOTS;
const SIZES = [
  { width: 360, height: 640 },
  { width: 810, height: 550 },
  { width: 1900, height: 1000 },
];

const prefer = (page: Page, key: string, value: string) =>
  page.addInitScript(([k, v]) => localStorage.setItem(k!, v!), [`ferrosky.${key}`, value]);

test.describe("instances and group", () => {
  let daemon: Daemon;
  test.setTimeout(120_000);
  test.use({ actionTimeout: 10_000 });
  test.beforeEach(async () => {
    daemon = await startDaemon({ login: true });
    await daemon.api("PUT", "/system/access/password", { password: "sternklar" });
  });
  test.afterEach(async () => {
    // A restart gives the main instance another process on Windows: end it through the API.
    await daemon.api("POST", "/system/shutdown").catch(() => null);
    await expect
      .poll(() => fetch(`${daemon.url}/api/v1/system/health`).then(() => true, () => false), { timeout: 30_000 })
      .toBe(false);
    await daemon.stop();
  });

  async function enter(page: Page, at: string, submit: string) {
    await page.goto(`${daemon.url}/#/system/instances`);
    await page.locator('input[autocomplete="current-password"]:visible').first().fill("sternklar");
    await page.getByRole("button", { name: submit, exact: true }).click();
    await expect(page.getByRole("heading", { name: at })).toBeVisible();
  }

  test("a second camera gets an instance and joins the group", async ({ page }) => {
    await enter(page, "Instances on this computer", "Sign in");
    await page.getByRole("textbox", { name: "Name of the new instance" }).fill("Kamera-2");
    await page.getByRole("button", { name: "Create and start" }).click();
    const open = page.getByRole("button", { name: "Open kamera-2" });
    await expect(open).toBeVisible({ timeout: 30_000 });

    await page.getByRole("textbox", { name: "Name of the group" }).fill("balkon");
    await page.getByRole("button", { name: "Set up group" }).click();
    await expect(page.getByText("This instance leads the group balkon.")).toBeVisible({ timeout: 60_000 });
    await expect(page.getByText("Connected: 1 of 1")).toBeVisible({ timeout: 60_000 });

    // The other instance opens on its own port, signed in.
    await expect(open).toBeVisible({ timeout: 30_000 });
    await open.click();
    await page.waitForURL((url) => url.origin !== daemon.url);
    expect(page.url()).not.toContain("access");
    await expect(page.getByRole("navigation", { name: "Main areas" }).or(page.getByRole("navigation").first())).toBeVisible();
    await page.goto(`${new URL(page.url()).origin}/#/system/instances`);
    await expect(page.getByText(/This instance is in the group balkon and follows/)).toBeVisible();

    // Back to the main one, and the group ends there.
    await page.getByRole("button", { name: `Open ${daemon.instance}` }).click();
    await page.waitForURL((url) => url.origin === daemon.url);
    await page.goto(`${daemon.url}/#/system/instances`);
    await page.getByRole("button", { name: "Dissolve group" }).click();
    await page.getByRole("dialog").getByRole("button", { name: "Dissolve group" }).click();
    await expect(page.getByRole("button", { name: "Set up group" })).toBeVisible({ timeout: 60_000 });
    await expect(open).toBeVisible({ timeout: 30_000 });
  });

  test("the page fits every size and theme with long German texts", async ({ page }) => {
    await prefer(page, "locale", "de");
    await daemon.api("POST", "/system/instances", { name: "kamera-mit-einem-langen-namen-32" });
    await enter(page, "Instanzen auf diesem Rechner", "Anmelden");
    await expect(page.getByText("Läuft").nth(1)).toBeVisible({ timeout: 30_000 });
    // Both instances want the same camera, chosen from here without opening the other one.
    for (const name of [daemon.instance, "kamera-mit-einem-langen-namen-32"]) {
      await daemon.api("PUT", `/system/instances/${name}/devices/camera`, { deviceId: "alpaca:http://192.168.1.20:11111/camera/0" });
    }
    for (const theme of ["day", "dark", "night"]) {
      await page.evaluate((value) => localStorage.setItem("ferrosky.theme", value), theme);
      await page.reload();
      await page.getByRole("button", { name: "Geräte von kamera-mit-einem-langen-namen-32" }).click();
      await expect(page.getByText(/Nur eine Instanz kann es verbinden/).first()).toBeVisible();
      for (const size of SIZES) {
        await page.setViewportSize(size);
        await expect(page.getByRole("button", { name: "Gruppe einrichten" })).toBeVisible();
        await settled(page);
        const wide = await page.evaluate(() =>
          [...document.querySelectorAll("html, main, main section, main li, main form")]
            .filter((e) => e.scrollWidth > e.clientWidth + 1)
            .map((e) => `${e.tagName}.${e.className}`),
        );
        expect(wide, `${theme} ${size.width}`).toEqual([]);
        if (SHOTS) {
          await page.setViewportSize({ width: size.width, height: 1600 });
          await page.screenshot({ path: `${SHOTS}/instances-${theme}-${size.width}.png` });
        }
      }
      const result = await new AxeBuilder({ page }).analyze();
      expect(result.violations.filter((v) => v.impact === "serious" || v.impact === "critical").map((v) => `${v.id}: ${v.nodes.map((n) => n.html).join(" ")}`)).toEqual([]);
    }
  });
});
