// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
//
// Own names, combined devices, the devices of each instance, and what a running sequence blocks.
import AxeBuilder from "@axe-core/playwright";
import { randomUUID } from "node:crypto";
import { expect, test, type Page } from "@playwright/test";
import { startDaemon, type Daemon } from "./daemon";
import { settled } from "./settled";

const SHOTS = process.env.SHOTS;
const SIZES = [
  { width: 360, height: 640 },
  { width: 810, height: 550 },
  { width: 1900, height: 1000 },
];
const LONG = "Okularauszug am großen Refraktor in der Gartensternwarte";

const prefer = (page: Page, key: string, value: string) =>
  page.addInitScript(([k, v]) => localStorage.setItem(k!, v!), [`ferrosky.${key}`, value]);

/** The page in German in every theme and size: nothing too wide, nothing seriously inaccessible. */
async function look(page: Page, name: string, ready: () => Promise<void>) {
  for (const theme of ["day", "dark", "night"]) {
    await prefer(page, "theme", theme);
    await page.reload();
    await ready();
    for (const size of SIZES) {
      await page.setViewportSize(size);
      await settled(page);
      const wide = await page.evaluate(() =>
        [...document.querySelectorAll("html, main, main section, main li, .card, .slot, dialog[open]")]
          .filter((e) => e.scrollWidth > e.clientWidth + 1)
          .map((e) => `${e.tagName}.${e.className}`),
      );
      expect(wide, `${name} ${theme} ${size.width}`).toEqual([]);
      if (SHOTS) {
        // The page scrolls inside the window: a tall window shows all of it.
        await page.setViewportSize({ width: size.width, height: 1600 });
        await settled(page);
        await page.screenshot({ path: `${SHOTS}/web-${name}-${theme}-${size.width}.png` });
      }
    }
    const result = await new AxeBuilder({ page }).analyze();
    expect(result.violations.filter((v) => v.impact === "serious" || v.impact === "critical").map((v) => `${v.id}: ${v.nodes.map((n) => n.html).join(" ")}`)).toEqual([]);
  }
}

test.describe("devices", () => {
  test.describe.configure({ mode: "serial" });
  test.setTimeout(120_000);
  let daemon: Daemon;
  test.beforeAll(async () => (daemon = await startDaemon()));
  test.afterAll(async () => {
    await daemon.api("POST", "/sequencer/stop").catch(() => null);
    await daemon?.stop();
  });

  test("a device gets an own name and goes back to the name of its driver", async ({ page }) => {
    await daemon.api("PUT", "/devices/focuser/connection", { deviceId: "sim:focuser" });
    await page.goto(`${daemon.url}/#/equipment`);
    const slot = page.locator('li[data-kind="focuser"]');
    const card = page.locator("#equipment-card-focuser");
    await card.getByRole("button", { name: /^Rename/ }).click();
    await page.getByRole("dialog").getByRole("textbox").fill(LONG);
    await page.keyboard.press("Enter");
    await expect(slot.getByText(LONG)).toBeVisible();
    await expect(card.getByText(LONG)).toBeVisible();

    await prefer(page, "locale", "de");
    await look(page, "names", () => expect(slot.getByText(LONG)).toBeVisible());
    await card.getByRole("button", { name: /umbenennen$/ }).click();
    await settled(page);
    if (SHOTS) await page.screenshot({ path: `${SHOTS}/web-rename-night-1900.png` });
    await page.setViewportSize(SIZES[0]!);
    if (SHOTS) await page.screenshot({ path: `${SHOTS}/web-rename-night-360.png` });
    await page.getByRole("button", { name: "Namen des Treibers verwenden" }).click();
    await expect(page.getByRole("dialog")).toHaveCount(0);
    await expect(slot.getByText(LONG)).toHaveCount(0);
  });

  test("devices are combined in a list", async ({ page }) => {
    await daemon.api("PUT", "/devices/weather/connection", { deviceId: "sim:weather" });
    const { id } = await daemon.api<{ id: string }>("GET", "/profiles/active");
    await daemon.api("PATCH", `/profiles/${id}/settings`, {
      hubs: [
        { id: "weather-1", kind: "weather", name: "Wetter auf dem Dach", members: ["sim:weather", "alpaca:http://192.168.1.20:11111/observingconditions/0"], sensorSources: { humidity: "sim:weather" } },
        { id: "safety-1", kind: "safetyMonitor", name: "Alles sicher", members: ["sim:safety-monitor", "sim:other"], minSafe: 1 },
      ],
    });
    await prefer(page, "locale", "de");
    await page.goto(`${daemon.url}/#/system/settings/combined`);
    await look(page, "combined", () => expect(page.getByRole("textbox").first()).toHaveValue("Wetter auf dem Dach"));
  });

  test("a running sequence blocks the starts that need its equipment, with a reason", async ({ page }) => {
    for (const kind of ["camera", "mount"]) await daemon.api("PUT", `/devices/${kind}/connection`, {});
    const node = (kind: string, extra: object = {}) => ({ id: randomUUID(), kind, ...extra });
    await daemon.api("POST", "/sequencer/load", {
      format: "ferrosky.sequence",
      version: 1,
      root: node("container.root", {
        items: [
          node("container.startArea"),
          node("container.targetArea", { items: [node("utility.wait", { params: { durationS: 600 } })] }),
          node("container.endArea"),
        ],
      }),
    });
    await daemon.api("POST", "/sequencer/start", { skipValidation: true });
    await prefer(page, "locale", "de");
    for (const [name, route, button] of [
      ["focus", "focus", "Autofokus starten"],
      ["polar", "polar", "Ausrichtung starten"],
    ] as const) {
      await page.goto(`${daemon.url}/#/${route}`);
      const start = page.getByRole("button", { name: button });
      const blocked = async () => {
        await expect(start).toBeVisible();
        await expect(start).toHaveAttribute("aria-disabled", "true");
        await expect(page.getByText(/^Eine Sequenz läuft/).first()).toBeVisible();
      };
      await look(page, `blocked-${name}`, blocked);
    }
    await daemon.api("POST", "/sequencer/stop");
    await expect(page.getByText(/^Eine Sequenz läuft/)).toHaveCount(0);
  });
});
