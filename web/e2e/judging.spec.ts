// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
//
// Judging pictures: course of the night, marked stars and the tilt inspector.
import AxeBuilder from "@axe-core/playwright";
import { expect as baseExpect, test, type Page } from "@playwright/test";
import { startDaemon, type Daemon } from "./daemon";
import { settled } from "./settled";

// A debug daemon needs seconds to find the stars of a picture while the computer is busy.
const expect = baseExpect.configure({ timeout: 20_000 });

const SIZES = [
  { width: 360, height: 640 },
  { width: 810, height: 550 },
  { width: 1900, height: 1000 },
];
const SHOTS = process.env.SHOTS;

type Picture = { id: string; hfrPx: number | null };
let daemon: Daemon;
const pictures = async () => (await daemon.api<{ items: Picture[] }>("GET", "/images?type=light")).items;

test.beforeAll(async () => {
  test.setTimeout(180_000);
  daemon = await startDaemon({
    sensor: [1600, 1200],
    config: { tables: ["[sim.sky]", "starDensityPerSqDeg = 6000.0", "limitingMag = 10.0"] },
  });
  await daemon.api("PUT", "/devices/camera/connection", {});
  await daemon.api("PUT", "/devices/filter-wheel/connection", {});
  await expect
    .poll(async () => {
      const devices = await daemon.api<Record<string, { connected: boolean }>>("GET", "/devices");
      return devices.camera?.connected && devices.filterWheel?.connected;
    }, { timeout: 30_000 })
    .toBe(true);
  const items = await daemon.api<{ name: string }[]>("GET", "/devices/filter-wheel/filters");
  let count = 0;
  for (const filter of [items[0]!, items[0]!, items[1]!, items[2]!]) {
    await daemon.api("POST", "/imaging/captures", {
      exposureS: 0.5,
      type: "light",
      filter: filter.name,
      save: true,
      targetName: "M 42",
    });
    count += 1;
    await expect.poll(async () => (await pictures()).filter((p) => p.hfrPx).length, { timeout: 40_000 }).toBe(count);
  }
});
test.afterAll(async () => daemon?.stop());

async function look(page: Page, name: string) {
  const size = page.viewportSize();
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/web-${name}-${size?.width}.png`, fullPage: name.startsWith("night") });
  const wide = await page.evaluate(() =>
    [...document.querySelectorAll("html, main, dialog[open] .body")].filter((e) => e.scrollWidth > e.clientWidth + 1).length,
  );
  expect(wide, `${name} ${size?.width}: too wide`).toBe(0);
  await settled(page);
  const { violations } = await new AxeBuilder({ page }).analyze();
  const serious = violations.filter((v) => v.impact === "serious" || v.impact === "critical");
  expect(serious.map((v) => `${v.id}: ${v.nodes.map((n) => n.target.join(" ")).join(", ")}`), name).toEqual([]);
}

test("a click in the course of the night opens the picture", async ({ page }) => {
  await page.addInitScript(() => localStorage.setItem("ferrosky.locale", "en"));
  await page.setViewportSize(SIZES[1]!);
  await page.goto(`${daemon.url}/#/capture`);
  await page.getByRole("radio", { name: "Course of the night" }).click();
  const details = page.getByTestId("night-details");
  await expect(details).toContainText("M 42");
  await expect(page.getByTestId("night-hfr")).toBeVisible();
  await page.getByRole("button", { name: "HFR" }).click();
  await expect(page.getByTestId("night-hfr")).toHaveCount(0);

  // With the keyboard: one picture back, then open it.
  const [, second] = await pictures();
  await page.getByRole("button", { name: "Previous image" }).press("Enter");
  await page.getByRole("button", { name: "Open picture" }).press("Enter");
  await expect(page.getByTestId("caption")).toHaveAttribute("data-image", second!.id);
  await page.goBack();

  // With the mouse: the ring marks the newest picture.
  await page.getByRole("button", { name: "HFR" }).waitFor();
  await page.getByTestId("night-stars").locator("circle").click({ force: true });
  await expect(page.getByTestId("caption")).toBeVisible();
});

test("the marks follow the picture and tilt is told in words", async ({ page }) => {
  await page.addInitScript(() => localStorage.setItem("ferrosky.locale", "en"));
  await page.setViewportSize(SIZES[2]!);
  await page.goto(`${daemon.url}/#/capture`);
  await page.getByRole("button", { name: "Mark stars" }).click();
  const rings = page.getByTestId("star-marks").locator("circle");
  await expect(rings.first()).toBeAttached();
  const [newest] = await pictures();
  const stars = await daemon.api<{ starCount: number }>("GET", `/images/${newest!.id}/stars`);
  const count = await rings.count();
  expect(count).toBeGreaterThan(100);
  expect(count).toBeLessThanOrEqual(Math.min(500, stars.starCount));
  await expect(page.getByText(`the ${count} brightest are marked`)).toBeVisible();
  await page.getByRole("button", { name: "Mark stars" }).click();
  await expect(rings).toHaveCount(0);

  await page.getByRole("button", { name: "Tilt" }).click();
  const dialog = page.getByRole("dialog", { name: "Tilt" });
  await expect(dialog.getByRole("listitem")).toHaveCount(9);
  await expect(dialog.getByRole("heading", { level: 3 })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(dialog).toBeHidden();
});

/** Six hours with four filters: the focus drifts, clouds pass, and the guider rests for a while. */
function night(real: object) {
  const end = new Date();
  return Array.from({ length: 180 }, (_, back) => {
    const n = 179 - back;
    const cloud = n >= 90 && n < 100 ? 1 : 0;
    return {
      ...real,
      id: `00000000-0000-7000-8000-${String(n).padStart(12, "0")}`,
      capturedAt: new Date(end.getTime() - back * 120_000).toISOString(),
      exposureS: 120,
      filter: ["L", "R", "G", "Ha"][Math.floor(n / 15) % 4],
      hfrPx: 2.1 + ((n / 60) % 1) * 0.5 + Math.sin(n * 1.7) * 0.08 + cloud,
      starCount: Math.round(640 + Math.cos(n * 0.9) * 40 - cloud * 420),
      guidingRmsArcsec: n >= 40 && n < 50 ? null : 0.6 + Math.abs(Math.sin(n * 2.3)) * 0.25,
    };
  });
}

for (const theme of ["dark", "night"]) {
  for (const size of SIZES) {
    test(`${size.width} ${theme}: axe and no overflow`, async ({ page }) => {
      await page.setViewportSize(size);
      await page.addInitScript((value) => {
        localStorage.setItem("ferrosky.theme", value);
        localStorage.setItem("ferrosky.locale", "de");
      }, theme);
      const [real] = await pictures();
      await page.route("**/images?type=light*", (route) => route.fulfill({ json: { items: night(real!), nextCursor: null } }));
      await page.goto(`${daemon.url}/#/capture/night`);
      await page.getByRole("button", { name: "Hintergrund" }).click();
      await expect(page.getByTestId("night-background")).toBeVisible();
      await look(page, `night-${theme}`);
      await page.goto(`${daemon.url}/#/capture`);
      await page.getByRole("button", { name: "Sterne markieren" }).click();
      await expect(page.getByTestId("star-marks")).toBeVisible();
      await look(page, `marks-${theme}`);
      const zoom = (await page.getByRole("button", { name: "1:1" }).boundingBox())!;
      const below = (await page.getByRole("button", { name: "Verkippung" }).boundingBox())!;
      expect(zoom.y + zoom.height, "the zoom buttons cover the next row").toBeLessThanOrEqual(below.y);
      await page.getByRole("button", { name: "Verkippung" }).click();
      await expect(page.getByRole("dialog").getByRole("listitem")).toHaveCount(9);
      await look(page, `tilt-${theme}`);
      await page.keyboard.press("Escape");
      await page.route("**/tilt", async (route) => {
        const tilt = (await (await route.fetch()).json()) as { zones: { row: number; column: number; hfrPx: number }[] };
        for (const zone of tilt.zones) zone.hfrPx = 2.9 - (zone.row + zone.column) * 0.12;
        const verdict = { worse: "topLeft", better: "bottomRight", percent: 19.8, level: "clear" };
        await route.fulfill({ json: { ...tilt, tilt: verdict, cornersPercent: 12 } });
      });
      await page.getByRole("button", { name: "Verkippung" }).click();
      await expect(page.getByText("Die Sterne oben links sind 20 % schlechter als unten rechts.")).toBeVisible();
      await look(page, `tilt-worse-${theme}`);
    });
  }
}
