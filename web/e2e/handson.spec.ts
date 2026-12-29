// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
//
// Takes the web pictures of docs/HANDSON.md and docs/HANDSON.de.md with simulated devices:
//   HANDSON=<folder> npx playwright test handson
import { expect, test, type Page } from "@playwright/test";
import { startDaemon, type Daemon } from "./daemon";
import { settled } from "./settled";

const OUT = process.env.HANDSON;
const WIDE = { width: 1280, height: 800 };
const PHONE = { width: 390, height: 844 };
const LANGUAGES = ["en", "de"] as const;
const PASSWORD = "clear skies";
const BLACK =
  "iVBORw0KGgoAAAANSUhEUgAAABAAAAAQCAIAAACQkWg2AAAAEElEQVR42mNgGAWjYBTAAAADEAAB1y2EYwAAAABJRU5ErkJggg==";

test.skip(!OUT, "set HANDSON to a folder");
test.describe.configure({ mode: "serial" });

let daemon: Daemon;
test.beforeAll(async () => {
  daemon = await startDaemon({
    login: true,
    instance: "observatory",
    sensor: [1600, 1200],
    config: { tables: ["[sim.sky]", "starDensityPerSqDeg = 6000.0", "limitingMag = 10.0", "[platesolve]", "simulator = true"] },
  });
});
test.afterAll(async () => daemon?.stop());

async function shot(page: Page, name: string, language: string) {
  await settled(page);
  await page.waitForLoadState("networkidle");
  await page.screenshot({ path: `${OUT}/web-${name}-${language}.png` });
}

async function speak(page: Page, language: string) {
  await page.addInitScript((value) => {
    localStorage.setItem("ferrosky.locale", value);
    localStorage.setItem("ferrosky.theme", "dark");
  }, language);
  // The pictures do not tell the name of the computer they were taken on.
  await page.route("**/api/v1/system/info", async (route) => {
    const answer = await route.fetch();
    await route.fulfill({ response: answer, json: { ...(await answer.json()), hostname: "ferrosky-pc" } });
  });
}

async function job(id: string, seconds: number) {
  const state = async () => (await daemon.api<{ state: string }>("GET", `/jobs/${id}`)).state;
  await expect.poll(state, { timeout: seconds * 1000 }).toBe("succeeded");
}

test("first contact: the password", async ({ browser }) => {
  for (const language of LANGUAGES) {
    const page = await browser.newPage({ viewport: PHONE, deviceScaleFactor: 2 });
    await speak(page, language);
    await page.goto(daemon.url);
    await expect(page.locator('input[name="repeat"]')).toBeVisible();
    await shot(page, "setup", language);
    await page.close();
  }
  await daemon.api("PUT", "/system/access/password", { password: PASSWORD });
  for (const language of LANGUAGES) {
    const page = await browser.newPage({ viewport: PHONE, deviceScaleFactor: 2 });
    await speak(page, language);
    await page.goto(daemon.url);
    await expect(page.locator('input[name="password"]')).toBeVisible();
    await expect(page.locator('input[name="repeat"]')).toHaveCount(0);
    await shot(page, "login", language);
    await page.locator('input[name="password"]').fill(PASSWORD);
    await page.locator('input[name="password"]').press("Enter");
    await expect(page.locator("header.bar")).toBeVisible();
    await shot(page, "first-steps", language);
    await page.close();
  }
});

test("a night with the simulated rig", async ({ browser }) => {
  test.setTimeout(600_000);
  const kinds = ["camera", "guide-camera", "mount", "focuser", "filter-wheel", "rotator", "safety-monitor", "weather"];
  for (const kind of kinds) await daemon.api("PUT", `/devices/${kind}/connection`, {});
  await expect
    .poll(async () => {
      const devices = await daemon.api<Record<string, { connected: boolean }>>("GET", "/devices");
      return Object.values(devices).filter((device) => device.connected).length;
    }, { timeout: 60_000 })
    .toBeGreaterThanOrEqual(kinds.length);
  await daemon.api("POST", "/site/sync", { latitudeDeg: 48.3, longitudeDeg: 11.9, elevationM: 480, source: "device", confirm: true });
  const mount = await daemon.api<{ status: { atPark: boolean } }>("GET", "/devices/mount");
  if (mount.status.atPark) await daemon.api("POST", "/devices/mount/unpark");
  await daemon.api("PUT", "/devices/mount/tracking", { enabled: true, mode: "sidereal" });

  const run = await daemon.api<{ id: string }>("POST", "/autofocus/runs", {
    exposureS: 1,
    initialPosition: 50000,
    options: { stepSize: 120, samples: 7, metric: "hfr", minRSquared: 0.5 },
  });
  await job(run.id, 180);
  for (let i = 0; i < 3; i++) {
    const { id } = await daemon.api<{ id: string }>("POST", "/imaging/captures", { exposureS: 2, type: "light", save: true, targetName: "M 81" });
    await job(id, 60);
  }
  await daemon.api("POST", "/targets", { name: "M 81", raDeg: 148.888, decDeg: 69.065 });
  await daemon.api("POST", "/guider/connection", { source: "simulator" });

  for (const language of LANGUAGES) {
    const context = await browser.newContext({ viewport: WIDE });
    const page = await context.newPage();
    await speak(page, language);
    // The pictures show a black sky, not the photographs of a survey.
    await page.route("**/surveys/*/{tiles/**,allsky}", (route) =>
      route.fulfill({ contentType: "image/png", body: Buffer.from(BLACK, "base64") }),
    );
    await page.goto(daemon.url);
    await page.locator('input[name="password"]').fill(PASSWORD);
    await page.locator('input[name="password"]').press("Enter");
    await expect(page.locator("header.bar")).toBeVisible();
    for (const area of ["", "equipment", "capture", "focus", "polar", "guiding", "targets"]) {
      await page.goto(`${daemon.url}/#/${area}`);
      await page.waitForTimeout(2500);
      await shot(page, area || "home", language);
    }
    await page.goto(`${daemon.url}/#/system/access`);
    await page.waitForTimeout(1000);
    await shot(page, "access", language);

    await page.goto(`${daemon.url}/#/atlas?name=M%2081&ra=148.888&dec=69.065`);
    await expect(page.getByRole("toolbar")).toBeVisible({ timeout: 30_000 });
    await page.waitForTimeout(4000);
    await shot(page, "atlas", language);

    await page.goto(`${daemon.url}/#/sequence/night`);
    if (language === "en") await page.getByRole("button", { name: "Load example plan" }).click();
    await page.waitForTimeout(4000);
    await shot(page, "night-plan", language);

    // The same pages on a phone.
    await page.setViewportSize(PHONE);
    for (const area of ["", "capture"]) {
      await page.goto(`${daemon.url}/#/${area}`);
      await page.waitForTimeout(2500);
      await shot(page, `phone-${area || "home"}`, language);
    }
    await context.close();
  }
});

test("guiding and a running sequence", async ({ browser }) => {
  test.setTimeout(600_000);
  await daemon.api("POST", "/guider/start", {});
  await expect
    .poll(async () => (await daemon.api<{ state: string }>("GET", "/guider/state")).state, { timeout: 240_000 })
    .toBe("guiding");
  await new Promise((resolve) => setTimeout(resolve, 45_000));
  const node = (kind: string, extra: Record<string, unknown> = {}) => ({ id: crypto.randomUUID(), kind, ...extra });
  const params = { name: "M 81", target: { raDeg: 148.888, decDeg: 69.065, epoch: "j2000" } };
  const lights = node("imaging.takeManyExposures", { params: { exposureS: 5, count: 60, type: "light", save: false } });
  await daemon.api("POST", "/sequencer/load", {
    format: "ferrosky.sequence",
    version: 1,
    root: node("container.root", {
      items: [
        node("container.startArea"),
        node("container.targetArea", { items: [node("container.deepSkyObject", { params, items: [lights] })] }),
        node("container.endArea"),
      ],
    }),
  });
  await daemon.api("POST", "/sequencer/start", {});
  await new Promise((resolve) => setTimeout(resolve, 20_000));
  for (const language of LANGUAGES) {
    const context = await browser.newContext({ viewport: WIDE });
    const page = await context.newPage();
    await speak(page, language);
    await page.goto(daemon.url);
    await page.locator('input[name="password"]').fill(PASSWORD);
    await page.locator('input[name="password"]').press("Enter");
    await expect(page.locator("header.bar")).toBeVisible();
    for (const [path, name] of [["guiding", "guiding-running"], ["sequence", "sequence-running"], ["sequence/tree", "sequence-tree"]] as const) {
      await page.goto(`${daemon.url}/#/${path}`);
      await page.waitForTimeout(4000);
      await page.screenshot({ path: `${OUT}/web-${name}-${language}.png` });
    }
    await context.close();
  }
  await daemon.api("POST", "/sequencer/stop");
});

test("several cameras: instances and group", async ({ browser }) => {
  test.setTimeout(120_000);
  await daemon.api("PUT", "/system/access/password", { password: PASSWORD });
  await daemon.api("POST", "/system/instances", { name: "camera-2" });
  await daemon.api("POST", "/system/instances", { name: "camera-3" });
  const running = async () =>
    (await daemon.api<{ instances: { state: string }[] }>("GET", "/system/instances")).instances.filter((i) => i.state === "running").length;
  await expect.poll(running, { timeout: 60_000 }).toBe(3);
  for (const language of LANGUAGES) {
    const page = await browser.newPage({ viewport: { width: 1280, height: 900 } });
    await speak(page, language);
    await page.goto(`${daemon.url}/#/system/instances`);
    await page.locator('input[name="password"]').fill(PASSWORD);
    await page.locator('input[name="password"]').press("Enter");
    await expect(page.locator('input[name="group"]')).toBeVisible();
    await shot(page, "instances", language);
    await page.close();
  }
});
