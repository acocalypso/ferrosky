// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
//
// Guiding, polar alignment and focus against a real simulator daemon. The adjustment phase of
// polar alignment needs a solvable sky, so its readout is tested on a canned session.
import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Page } from "@playwright/test";
import { startDaemon, type Daemon } from "./daemon";
import { settled } from "./settled";

const SIZES = [
  { width: 360, height: 640 },
  { width: 640, height: 360 },
  { width: 1280, height: 800 },
];
const SHOTS = process.env.SHOTS;

let daemon: Daemon;

test.describe.configure({ mode: "serial" });
test.beforeAll(async () => {
  daemon = await startDaemon({ sensor: [1280, 960] });
  for (const kind of ["camera", "guide-camera", "mount", "focuser"]) {
    await daemon.api("PUT", `/devices/${kind}/connection`, {});
  }
  await expect(async () => {
    const devices = await daemon.api<Record<string, { connected: boolean }>>("GET", "/devices");
    expect(Object.values(devices).filter((d) => d.connected)).toHaveLength(4);
  }).toPass();
  await daemon.api("PUT", "/devices/mount/tracking", { enabled: true, mode: "sidereal" });
});
test.afterAll(async () => daemon?.stop());

const button = (page: Page, name: string | RegExp) => page.locator("main").getByRole("button", { name, exact: typeof name === "string" });

async function shot(page: Page, name: string) {
  const size = page.viewportSize();
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/${name}-${size?.width}x${size?.height}.png`, fullPage: true });
}

/** No sideways scrolling and no serious axe finding, at every size in dark and night. */
async function check(page: Page, path: string, name: string, ready: (page: Page) => Promise<void>) {
  for (const theme of ["dark", "night"]) {
    for (const size of SIZES) {
      await page.setViewportSize(size);
      await page.goto(`${daemon.url}/#/${path}`);
      await page.evaluate((value) => localStorage.setItem("ferrosky.theme", value), theme);
      await page.reload();
      await ready(page);
      await shot(page, `${name}-${theme}`);
      const wide = await page.evaluate(() =>
        [...document.querySelectorAll("html, main")].filter((e) => e.scrollWidth > e.clientWidth + 1).map((e) => e.tagName),
      );
      expect(wide, `${name} ${theme} ${size.width}`).toEqual([]);
      // Only the content area scrolls; a taller document would let the whole app slide away.
      const spill = await page.evaluate(() => document.documentElement.scrollHeight - document.documentElement.clientHeight);
      expect(spill, `${name} ${theme} ${size.width} document height`).toBeLessThanOrEqual(1);
      await settled(page);
      const result = await new AxeBuilder({ page }).analyze();
      const serious = result.violations
        .filter((v) => v.impact === "serious" || v.impact === "critical")
        .map((v) => `${v.id}: ${v.nodes.map((n) => n.target.join(" ")).join(", ")}`);
      expect(serious, `${name} ${theme} ${size.width}`).toEqual([]);
    }
  }
}

async function german(page: Page, path: string, name: string, text: string) {
  await page.setViewportSize(SIZES[0]!);
  await page.goto(daemon.url);
  await page.evaluate(() => {
    localStorage.setItem("ferrosky.locale", "de");
    localStorage.setItem("ferrosky.theme", "dark");
  });
  await page.goto(`${daemon.url}/#/${path}`);
  await page.reload();
  await expect(page.locator("main").getByText(text).first()).toBeVisible();
  await shot(page, `${name}-de`);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth + 1)).toBe(true);
}

test("guiding: connect, calibrate, reload, pause, refusal of polar alignment, stop", async ({ page }) => {
  test.setTimeout(300_000);
  await page.setViewportSize(SIZES[0]!);
  await page.goto(`${daemon.url}/#/guiding`);
  await expect(page.getByText("Guider not connected")).toBeVisible();
  await shot(page, "guiding-disconnected");
  // The simulated frames calibrate in under a minute; the guide camera takes several.
  await daemon.api("POST", "/guider/connection", { source: "simulator" });
  await expect(button(page, "Start guiding")).toBeInViewport();
  await button(page, "Start guiding").click();
  await expect(page.getByText("Calibrating: the mount is moving")).toBeVisible({ timeout: 30_000 });
  await page.reload();
  await expect(page.getByText(/Calibrating: the mount is moving|Settling|^Guiding$/).first()).toBeVisible();
  await expect(button(page, "Stop")).toBeInViewport();

  // Polar alignment is refused while the calibration holds the guider.
  await page.goto(`${daemon.url}/#/polar`);
  await button(page, "Start alignment").click();
  await page.getByRole("dialog").getByRole("button", { name: "Start alignment" }).click();
  await expect(page.getByText(/A running task is using this/).first()).toBeVisible();

  await page.goto(`${daemon.url}/#/guiding`);

  await expect(page.locator("main").getByRole("status").getByText("Guiding", { exact: true })).toBeVisible({
    timeout: 180_000,
  });
  await expect(page.locator("main figcaption")).toContainText(/Last RA -?\d/, { timeout: 20_000 });
  await expect(page.locator("main tr.total td").first()).toHaveText(/\d/);

  await button(page, "Pause").click();
  await expect(page.getByText("Guiding paused")).toBeVisible({ timeout: 30_000 });
  await button(page, "Resume").click();
  await expect(page.getByText("Guiding paused")).toBeHidden({ timeout: 30_000 });

  await expect(page.locator("main figcaption")).toContainText(/Last RA -?\d/);
  await shot(page, "guiding-running");
  await check(page, "guiding", "guiding-run", async (p) => {
    await expect(p.locator("main figcaption")).toContainText(/Last RA -?\d/);
    await expect(p.locator("main canvas").first()).toBeVisible();
  });
  await german(page, "guiding", "guiding", "Guiding läuft");
  await page.evaluate(() => localStorage.setItem("ferrosky.locale", "en"));
  await page.reload();
  await button(page, "Stop").click();
  await expect(page.getByText("Ready", { exact: true })).toBeVisible({ timeout: 30_000 });
  await page.reload();
  await expect(page.locator("main figcaption")).toContainText(/Last RA -?\d/);
});

test("polar: start, reload in the middle, stop", async ({ page }) => {
  await page.setViewportSize(SIZES[0]!);
  await page.goto(`${daemon.url}/#/polar`);
  await expect(page.getByText("The mount will move", { exact: false }).first()).toBeVisible();
  await expect(button(page, "Start alignment")).toBeInViewport();
  await shot(page, "polar-setup");
  await check(page, "polar", "polar-setup", async (p) => expect(button(p, "Start alignment")).toBeVisible());
  await german(page, "polar", "polar-setup", "Ausrichtung starten");
  await page.evaluate(() => localStorage.setItem("ferrosky.locale", "en"));
  await page.reload();

  await page.setViewportSize(SIZES[0]!);
  await button(page, "Start alignment").click();
  await page.getByRole("dialog").getByRole("button", { name: "Start alignment" }).click();
  await expect(button(page, "Stop alignment")).toBeVisible();
  await page.reload();
  await expect(button(page, "Stop alignment")).toBeVisible();
  await expect(page.locator('li[aria-current="step"]')).toHaveText("Point 1");
  await shot(page, "polar-measuring");
  await button(page, "Stop alignment").click();
  await expect(page.getByRole("heading", { name: "Alignment stopped" })).toBeVisible({ timeout: 40_000 });
  await button(page, "New alignment").click();
  await expect(button(page, "Start alignment")).toBeVisible();
});

/** Serves one session in its adjustment phase, measured `ageS` ago. */
async function canned(page: Page, options: { northern: boolean; ageS?: number; az: number; alt: number; turns?: [number, number]; ended?: boolean }) {
  const id = "0190a000-0000-7000-8000-000000000001";
  const jobId = "0190a000-0000-7000-8000-000000000002";
  // The way from the first measurement to the present one.
  const measured = (index: number, factor: number) => ({
    ...measurement,
    sampleIndex: index,
    azimuthErrorArcmin: options.az * factor,
    altitudeErrorArcmin: options.alt * (factor + (index % 2 ? 0 : 0.4 * (factor - 1))),
    totalErrorArcmin: Math.hypot(options.az, options.alt) * factor,
  });
  const measurement = {
    sessionId: id,
    initialAzimuthErrorArcmin: options.az * 3,
    initialAltitudeErrorArcmin: options.alt * 3,
    initialTotalErrorArcmin: Math.hypot(options.az, options.alt) * 3,
    toleranceArcmin: 1,
    northern: options.northern,
    ...(options.turns ? { azimuthTurns: options.turns[0], altitudeTurns: options.turns[1] } : {}),
    status: "valid",
    estimation: "continuous",
    initialErrorLarge: false,
    initialErrorHuge: false,
    declinationSpreadLarge: false,
    nearEastWest: false,
  };
  await page.route(/\/api\/v1\/jobs\?.*polar/, (route) => route.fulfill({ json: { items: [{ id: jobId }], nextCursor: null } }));
  await page.route(/\/api\/v1\/events\?.*polar/, (route) => {
    // Each reload starts an independent snapshot with the requested measurement age.
    const at = new Date(Date.now() - (options.ageS ?? 0) * 1000).toISOString();
    return route.fulfill({
      json: {
        events: [
          { seq: 1, at, topic: "polar.step", data: { sessionId: id, step: "adjusting", index: 4 } },
          ...[3, 2.7, 2.3, 2, 1.6, 1.4, 1.2, 1].map((factor, i) => ({
            seq: i + 2,
            at,
            topic: "polar.measurement",
            data: measured(i + 4, factor),
          })),
        ],
        lastSeq: 9,
        gap: false,
      },
    });
  });
  await page.route(/\/polar-alignment\/sessions\/(active|[0-9a-f-]+)$/, (route) =>
    route.fulfill({
      json: options.ended
        ? {
            id,
            jobId,
            status: "ended",
            step: "finished",
            index: 5,
            ended: { sessionId: id, reason: "completed", achieved: true, final: measured(11, 1), error: null },
          }
        : { id, jobId, status: "running", step: "adjusting", index: 4 },
    }),
  );
}

const axis = (page: Page, name: "azimuth" | "altitude") => page.locator(`[data-axis="${name}"]`);

for (const { northern, az, alt, words, arrows } of [
  { northern: true, az: 42.5, alt: 7.2, words: ["Left (west)", "Down"], arrows: ["left", "down"] },
  { northern: true, az: -3, alt: -2, words: ["Right (east)", "Up"], arrows: ["right", "up"] },
  { northern: false, az: 3, alt: 2, words: ["Left (east)", "Up"], arrows: ["left", "up"] },
  { northern: false, az: -123.4, alt: -2, words: ["Right (west)", "Down"], arrows: ["right", "down"] },
]) {
  test(`polar adjustment ${northern ? "north" : "south"}, ${az}/${alt}`, async ({ page }) => {
    await canned(page, { northern, az, alt });
    await page.setViewportSize(SIZES[0]!);
    await page.goto(`${daemon.url}/#/polar`);
    await expect(axis(page, "azimuth")).toContainText(words[0]!);
    await expect(axis(page, "altitude")).toContainText(words[1]!);
    await expect(axis(page, "azimuth")).toHaveAttribute("data-arrow", arrows[0]!);
    await expect(axis(page, "altitude")).toHaveAttribute("data-arrow", arrows[1]!);
    await expect(axis(page, "altitude")).toBeInViewport({ ratio: 1 });
  });
}

test("polar adjustment readout at every size, live, German and stale", async ({ page }) => {
  await canned(page, { northern: true, az: -123.4, alt: 47.9, turns: [-2.05, 1.5] });
  await check(page, "polar", "polar-adjust", async (p) => {
    await expect(axis(p, "altitude")).toContainText("Down");
    await expect(axis(p, "altitude")).toContainText("1.50 turns clockwise");
  });
  await german(page, "polar", "polar-adjust", "Rechts (Osten)");
  await expect(axis(page, "azimuth")).toContainText("2,05 Umdrehungen linksherum");
  await expect(page.getByRole("button", { name: "Ausrichtung stoppen" })).toBeInViewport({ ratio: 1 });
  await page.unrouteAll();
  await canned(page, { northern: true, az: -123.4, alt: 47.9, ageS: 90 });
  await page.evaluate(() => localStorage.setItem("ferrosky.locale", "en"));
  await check(page, "polar", "polar-stale", async (p) => {
    await expect(p.getByText("Data is old. Do not turn.")).toBeVisible();
    await expect(axis(p, "azimuth")).toHaveAttribute("data-arrow", "none");
    await expect(axis(p, "azimuth")).not.toContainText("Right");
    await expect(axis(p, "azimuth")).not.toContainText("turns");
  });
});

test("polar adjustment on an upright phone shows both arrows without scrolling", async ({ page }) => {
  await page.setViewportSize({ width: 412, height: 860 });
  await page.addInitScript(() => localStorage.setItem("ferrosky.locale", "de"));
  await canned(page, { northern: true, az: -101.5, alt: 89.7 });
  await page.goto(`${daemon.url}/#/polar`);
  const bar = await page.getByRole("navigation").last().boundingBox();
  for (const name of ["azimuth", "altitude"] as const) {
    await expect(axis(page, name)).toBeVisible();
    const card = await axis(page, name).boundingBox();
    expect(card!.y + card!.height).toBeLessThanOrEqual(bar!.y);
  }
  await shot(page, "polar-phone");
});

test("polar adjustment close to the pole and its result at every size", async ({ page }) => {
  await canned(page, { northern: true, az: -1.383, alt: 1.883 });
  await check(page, "polar", "polar-close", async (p) => {
    await expect(p.getByRole("img", { name: "Target: error 2′ 20″, tolerance 1′" })).toBeInViewport();
    await expect(p.getByText("Total error, 7′ 1″ at the start")).toBeVisible();
  });
  await page.unrouteAll();
  await canned(page, { northern: true, az: -0.367, alt: 0.233, ended: true });
  await check(page, "polar", "polar-good", async (p) => {
    await expect(p.getByRole("heading", { name: "The polar alignment is good" })).toBeVisible();
    await expect(p.locator(".last")).toHaveText("26″");
  });
  await german(page, "polar", "polar-good", "Die Polausrichtung ist gut");
});

test("focus: move, run, reload in the middle, stop", async ({ page }) => {
  test.setTimeout(180_000);
  // The few stars of the small simulator frames scatter: steps wide enough for a clear curve, any fit counts.
  const profile = await daemon.api<{ id: string }>("GET", "/profiles/active");
  const patched = await page.request.patch(`${daemon.url}/api/v1/profiles/${profile.id}/settings`, {
    headers: { Authorization: `Bearer ${daemon.token}`, "Content-Type": "application/merge-patch+json" },
    data: JSON.stringify({ autofocus: { minRSquared: 0 } }),
  });
  expect(patched.ok()).toBe(true);
  await page.setViewportSize(SIZES[0]!);
  await page.goto(`${daemon.url}/#/focus`);
  await expect(button(page, "Start autofocus")).toBeInViewport();
  await button(page, "+ Out").click();
  await expect(page.getByText("50100", { exact: true })).toBeVisible();
  await button(page, "− In").click();
  await expect(page.getByText("50000", { exact: true })).toBeVisible();

  await page.getByText("Run settings").click();
  await page.getByRole("textbox", { name: "Exposure" }).fill("5");
  await page.getByRole("textbox", { name: "Step size" }).fill("300");
  await page.getByRole("textbox", { name: "Positions" }).fill("7");
  await button(page, "Start autofocus").click();
  await expect(button(page, "Stop autofocus")).toBeVisible();
  // A move is refused while the run holds the focuser.
  await expect(button(page, "+ Out")).toHaveAttribute("aria-disabled", "true");
  await expect(page.locator("main circle").first()).toBeVisible({ timeout: 30_000 });
  await page.reload();
  await expect(page.locator("main circle").first()).toBeVisible();
  await shot(page, "focus-running");
  await expect(button(page, "Start autofocus")).toBeVisible({ timeout: 90_000 });
  await expect(page.locator("main").getByText("Focused").first()).toBeVisible();
  await expect(page.getByText(/Best position \d+/)).toBeVisible();

  await page.locator("main ul button").first().click();
  await expect(page.getByRole("dialog").getByRole("img", { name: /Image of step/ })).toBeVisible();
  await shot(page, "focus-step");
  await page.keyboard.press("Escape");

  await check(page, "focus", "focus-done", async (p) => expect(p.getByText(/Best position \d+/)).toBeVisible());
  await german(page, "focus", "focus", "Autofokus starten");
  await page.evaluate(() => localStorage.setItem("ferrosky.locale", "en"));
  await page.reload();

  await button(page, "Start autofocus").click();
  await button(page, "Stop autofocus").click();
  await expect(page.locator("main").getByText("Stopped").first()).toBeVisible({ timeout: 40_000 });
});
