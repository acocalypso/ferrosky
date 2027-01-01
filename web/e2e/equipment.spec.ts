// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Page } from "@playwright/test";
import { createServer, type Server } from "node:http";
import type { AddressInfo } from "node:net";
import { startDaemon, type Daemon } from "./daemon";
import { settled } from "./settled";

const SIZES = [
  { width: 360, height: 640 },
  { width: 640, height: 360 },
  { width: 1280, height: 800 },
];
const SHOTS = process.env.SHOTS;

async function shot(page: Page, name: string, fullPage = true) {
  const size = page.viewportSize();
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/${name}-${size?.width}x${size?.height}.png`, fullPage });
}

async function seriousViolations(page: Page) {
  await settled(page);
  const result = await new AxeBuilder({ page }).analyze();
  return result.violations
    .filter((v) => v.impact === "serious" || v.impact === "critical")
    .map((v) => `${v.id}: ${v.nodes.map((n) => n.target.join(" ")).join(", ")}`);
}

const overflow = (page: Page) =>
  page.evaluate(() =>
    [...document.querySelectorAll("html, main, .card, .slot")]
      .filter((e) => e.scrollWidth > e.clientWidth + 1)
      .map((e) => `${e.tagName}.${e.className}`),
  );

const slot = (page: Page, kind: string) => page.locator(`li[data-kind="${kind}"]`);
const card = (page: Page, kind: string) => page.locator(`#equipment-card-${kind}`);

/** The `mount.jog` rates the page sends. */
function jogFrames(page: Page): number[] {
  const rates: number[] = [];
  page.on("websocket", (socket) =>
    socket.on("framesent", ({ payload }) => {
      const frame = JSON.parse(String(payload)) as { op: string; rateDegS?: number };
      if (frame.op === "mount.jog") rates.push(frame.rateDegS ?? -1);
    }),
  );
  return rates;
}

test.describe("equipment", () => {
  test.describe.configure({ mode: "serial" });
  let daemon: Daemon;
  test.beforeAll(async () => (daemon = await startDaemon()));
  test.afterAll(async () => daemon?.stop());

  async function open(page: Page) {
    await page.goto(`${daemon.url}/#/equipment`);
    await expect(slot(page, "mount")).toBeVisible();
  }

  test("connect all reports the failed device and connects the rest", async ({ page }) => {
    const { id } = await daemon.api<{ id: string }>("GET", "/profiles/active");
    const set = (deviceId: string) =>
      fetch(`${daemon.url}/api/v1/profiles/${id}/settings`, {
        method: "PATCH",
        headers: { "Content-Type": "application/merge-patch+json" },
        body: JSON.stringify({ devices: { focuser: { deviceId } } }),
      });
    await set("sim:nothing");
    await page.setViewportSize(SIZES[0]!);
    await open(page);
    await shot(page, "start");
    await page.getByRole("button", { name: "Connect all", exact: true }).click();
    await expect(page.getByText("10 of 11 devices connected.")).toBeVisible({ timeout: 30_000 });
    await expect(slot(page, "focuser").getByRole("alert")).toBeVisible();
    await expect(slot(page, "weather")).toContainText("Simulator Weather");
    await expect(card(page, "mount")).toBeVisible();
    await shot(page, "failed");

    // Choose the right focuser: the list is searched and the choice saved in the profile.
    await slot(page, "focuser").getByRole("button", { name: "Change: Focuser" }).click();
    await page.getByRole("dialog").getByRole("button", { name: /Simulator Focuser/ }).click();
    await expect(card(page, "focuser")).toBeVisible();
    const profile = await daemon.api<{ settings: { devices: { focuser: { deviceId: string } } } }>("GET", "/profiles/active");
    expect(profile.settings.devices.focuser.deviceId).toBe("sim:focuser");
    await expect(slot(page, "focuser").getByRole("button", { name: /^(Choose device|Change): Focuser/ })).toHaveCount(0);
    await expect(page.getByRole("button", { name: "Equipment profile" })).toHaveAttribute("aria-disabled", "true");
  });

  test("a slot without a device waits behind a button", async ({ page }) => {
    await open(page);
    await expect(slot(page, "guider")).toHaveCount(0);
    const more = page.getByRole("button", { name: "Add another device (1 free)" });
    await more.click();
    await expect(slot(page, "guider")).toContainText("No device");
    await page.getByRole("button", { name: "Hide unused devices" }).click();
    await expect(slot(page, "guider")).toHaveCount(0);
    // Nothing connected as guider: the status bar does not mention one, the safety monitor it does.
    await expect(page.locator("header.bar")).toContainText("Safe");
    await expect(page.locator("header.bar")).not.toContainText(/guider/i);
  });

  test("focuser moves, camera cooling survives a reload", async ({ page }) => {
    await open(page);
    const focuser = card(page, "focuser");
    const before = await daemon.api<{ status: { position: number } }>("GET", "/devices/focuser");
    await focuser.getByRole("button", { name: "Move 50 steps out" }).click();
    await expect(focuser).toContainText(String(before.status.position + 50), { timeout: 20_000 });

    const camera = card(page, "camera");
    await camera.getByRole("button", { name: "Cool to target" }).click();
    await expect(camera.getByText(/Temperature ramp to/)).toBeVisible();
    await page.reload();
    await expect(camera.getByText(/Temperature ramp to/)).toBeVisible();
    await camera.getByRole("button", { name: "Cancel ramp" }).click();
    await expect(camera.getByText(/Temperature ramp to/)).toBeHidden();

    // A default of the profile reaches the connected camera.
    await camera.getByText("Defaults for exposures").click();
    await camera.getByRole("textbox", { name: "Gain" }).fill("120");
    await camera.getByRole("textbox", { name: "Gain" }).press("Enter");
    await expect
      .poll(async () => (await daemon.api<{ status: { gain: number } }>("GET", "/devices/camera")).status.gain)
      .toBe(120);
  });

  test("holding a direction repeats and releasing sends one stop", async ({ page }) => {
    const rates = jogFrames(page);
    await page.setViewportSize(SIZES[0]!);
    await open(page);
    const north = card(page, "mount").getByRole("button", { name: "Move north while held" });
    await north.scrollIntoViewIfNeeded();
    await north.hover();
    await page.mouse.down();
    await expect.poll(() => rates.length, { timeout: 10_000 }).toBeGreaterThanOrEqual(3);
    await expect(north).toHaveAttribute("aria-pressed", "true");
    await page.mouse.up();
    await expect.poll(() => rates.at(-1)).toBe(0);
    const count = rates.length;
    // Longer than the repeat interval: nothing may follow the stop.
    await page.waitForTimeout(1200);
    expect(rates.length).toBe(count);
    expect(rates.filter((r) => r === 0)).toHaveLength(1);
  });

  test("park asks, a parked mount refuses to move, unpark works", async ({ page }) => {
    await open(page);
    const mount = card(page, "mount");
    await mount.getByRole("button", { name: "Park", exact: true }).click();
    await page.getByRole("dialog").getByRole("button", { name: "Park", exact: true }).click();
    await expect(mount.getByText("Parked", { exact: true })).toBeVisible({ timeout: 30_000 });
    await expect(mount.getByRole("button", { name: "Move north while held" })).toHaveAttribute("aria-disabled", "true");
    await expect(mount.getByText("The mount is parked. Unpark it first.")).toBeVisible();
    await mount.getByRole("button", { name: "Unpark" }).click();
    await expect(mount.getByRole("button", { name: "Park", exact: true })).toBeVisible();
  });

  for (const size of SIZES) {
    for (const theme of ["dark", "night"]) {
      for (const lang of ["en", "de"]) {
        test(`${size.width}x${size.height} ${theme} ${lang}: axe and no overflow`, async ({ page }) => {
          await page.setViewportSize(size);
          await page.addInitScript(
            ([t, l]) => {
              localStorage.setItem("ferrosky.theme", t!);
              localStorage.setItem("ferrosky.locale", l!);
            },
            [theme, lang],
          );
          await open(page);
          await expect(card(page, "weather")).toBeVisible();
          await expect(card(page, "filterWheel").getByRole("button").first()).toBeVisible();
          await shot(page, `${theme}-${lang}`);
          await shot(page, `view-${theme}-${lang}`, false);
          expect(await overflow(page)).toEqual([]);
          expect(await seriousViolations(page)).toEqual([]);
          // The page scrolls inside the shell: a tall window shows every card.
          await page.setViewportSize({ width: size.width, height: 3600 });
          expect(await overflow(page)).toEqual([]);
          await shot(page, `tall-${theme}-${lang}-h${size.height}`);
        });
      }
    }
  }

  test("disconnect all, then the slots say so", async ({ page }) => {
    await open(page);
    await page.getByRole("button", { name: "Disconnect all" }).click();
    await expect(slot(page, "mount").getByRole("button", { name: "Connect Mount" })).toBeVisible({ timeout: 30_000 });
    await expect(page.locator(".card-slot")).toHaveCount(0);
  });
});

test("missing drivers are named and the right INDI driver is found by the model", async ({ page }) => {
  const daemon = await startDaemon();
  try {
    const driver = (id: string, name: string, family: string, models: string[], suggestedFor: string[] = []) => ({
      id, name, family, manufacturer: null, version: null, installed: true, models, suggestedFor,
    });
    let server: Record<string, unknown> = {
      configured: null,
      running: false,
      active: null,
      managedSupported: true,
      setup: {
        serverInstalled: true,
        proposal: { mode: "managed", host: "127.0.0.1", port: 7624, drivers: ["indi_asi_ccd"] },
      },
    };
    const sent: unknown[] = [];
    await page.route("**/api/v1/indi/server", async (route) => {
      if (route.request().method() === "PUT") {
        const configured = route.request().postDataJSON() as unknown;
        sent.push(configured);
        server = { ...server, configured };
      }
      await route.fulfill({ json: server });
    });
    await page.route("**/api/v1/indi/server/restart", (route) => {
      server = { ...server, running: true, active: server.configured };
      return route.fulfill({ json: server });
    });
    await page.route("**/api/v1/indi/drivers", (route) =>
      route.fulfill({
        json: {
          items: [
            driver("indi_asi_ccd", "ZWO CCD", "CCDs", ["ZWO CCD"], ["ASI585MC"]),
            driver("indi_ioptronv3_telescope", "iOptron v3", "Telescopes", ["iOptron CEM26", "iOptron GEM28"]),
          ],
        },
      }),
    );
    await page.route("**/api/v1/system/serial-ports", (route) =>
      route.fulfill({ json: { items: [{ name: "/dev/ttyUSB0", kind: "usb", product: "FT232R USB UART" }] } }),
    );
    const usb = (id: string, product: string, installed: boolean) => ({
      id, vendorId: 1, productId: 2, manufacturer: null, product, serialNumber: null,
      candidates: [
        { name: "SDK", backend: "native", installed: false, install: "Install the library of the maker." },
        { name: "INDI", backend: "indi", installed, install: "Install the package.", driver: "indi_asi_ccd" },
      ],
    });
    await page.route("**/api/v1/devices/usb", (route) =>
      route.fulfill({ json: { items: [usb("1", "ASI585MC", true), usb("2", "Uranus-C", false)] } }),
    );
    for (const size of SIZES) {
      await page.setViewportSize(size);
      await page.goto(`${daemon.url}/#/equipment`);
      await page.reload();
      await expect(page.getByText("Uranus-C: no driver installed", { exact: false })).toBeVisible();
      await page.getByText("Device not found? INDI and Alpaca servers").click();
      const search = page.getByLabel("Search driver by maker or model");
      await search.fill("gem28");
      await expect(page.getByRole("button", { name: "Add iOptron GEM28" })).toBeVisible();
      await shot(page, "driver-setup");
      expect(await overflow(page)).toEqual([]);
      expect(await seriousViolations(page)).toEqual([]);
    }
    await page.getByRole("button", { name: "Add iOptron GEM28" }).click();
    await page.getByRole("button", { name: /Serial port/ }).click();
    await page.getByRole("option", { name: /ttyUSB0/ }).click();
    await page.getByRole("button", { name: "Save and start" }).click();
    await expect(page.getByText("INDI is running. Now choose the devices.")).toBeVisible();
    expect(sent).toEqual([
      {
        mode: "managed",
        host: "127.0.0.1",
        port: 7624,
        drivers: ["indi_asi_ccd", "indi_ioptronv3_telescope"],
        ports: { indi_ioptronv3_telescope: "/dev/ttyUSB0" },
      },
    ]);
  } finally {
    await daemon.stop();
  }
});

test("the tilt of an alt-azimuth mount is measured after a question and switched off again", async ({ page }) => {
  const daemon = await startDaemon();
  try {
    await daemon.api("PUT", "/devices/mount/connection", { deviceId: "sim:mount" });
    let state: Record<string, unknown> = { applies: true, compensate: false, tracking: "off" };
    const sent: unknown[] = [];
    await page.route("**/api/v1/devices/mount/tilt", (route) => {
      if (route.request().method() === "PUT") {
        sent.push(route.request().postDataJSON());
        state = { ...state, compensate: false, tracking: "off" };
      }
      return route.fulfill({ json: state });
    });
    await page.route("**/api/v1/observatory/mount-tilt", (route) => {
      sent.push(route.request().postDataJSON());
      return route.fulfill({ status: 409, contentType: "application/problem+json", json: { type: "about:blank", title: "Conflict", status: 409, reason: "device-busy" } });
    });
    await page.goto(`${daemon.url}/#/equipment`);
    const tilt = card(page, "mount").getByRole("region", { name: "Tilt of the base" });
    await tilt.getByLabel("First azimuth").fill("100");
    await tilt.getByLabel("Last azimuth").fill("110");
    await tilt.getByLabel("Last azimuth").blur();
    await expect(tilt.getByRole("button", { name: "Measure the tilt" })).toHaveAttribute("aria-disabled", "true");
    await tilt.getByLabel("Last azimuth").fill("240");
    await tilt.getByLabel("Last azimuth").blur();
    await shot(page, "tilt-start");
    await tilt.getByRole("button", { name: "Measure the tilt" }).click();
    expect(sent).toEqual([]);
    await page.getByRole("button", { name: "Start measuring" }).click();
    await expect.poll(() => sent.length).toBe(1);
    expect(sent[0]).toEqual({ capture: { exposureS: 2 }, azimuthFromDeg: 100, azimuthToDeg: 240 });

    state = {
      applies: true,
      compensate: true,
      tracking: "gotoOnly",
      driftArcsecPerS: 0.42,
      measured: { leanDeg: 1.8, lowSideAzimuthDeg: 146.3, uncertaintyDeg: 0.02, residualArcsec: 9, azimuthOffsetDeg: 3, altitudeOffsetDeg: 0.1, points: 4, measuredAt: "2026-12-29T18:00:00Z" },
    };
    await expect(tilt.getByText("The base leans 1.80° (± 0.02°) to the south-east, azimuth 146°.")).toBeVisible();
    for (const size of SIZES) {
      await page.setViewportSize(size);
      await shot(page, "tilt-measured");
      expect(await overflow(page)).toEqual([]);
      expect(await seriousViolations(page)).toEqual([]);
    }
    await tilt.getByRole("switch", { name: "Correct the tilt" }).click();
    await expect.poll(() => sent.at(-1)).toEqual({ compensate: false });
  } finally {
    await daemon.stop();
  }
});

test.describe("a device that the search does not find", () => {
  let daemon: Daemon;
  let server: Server;
  test.beforeAll(async () => {
    daemon = await startDaemon();
    // An Alpaca server without a list of its devices: only focuser 2 answers.
    server = createServer((request, response) => {
      const known = request.url?.startsWith("/api/v1/focuser/2/name");
      response.writeHead(known ? 200 : 404, { "Content-Type": "application/json" });
      response.end(known ? JSON.stringify({ ErrorNumber: 0, ErrorMessage: "", Value: "Bare focuser" }) : "");
    });
    await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  });
  test.afterAll(async () => {
    server?.close();
    await daemon?.stop();
  });

  test("is added in the dialog by its Alpaca address and number", async ({ page }) => {
    await page.goto(`${daemon.url}/#/equipment`);
    await slot(page, "focuser").getByRole("button", { name: /: Focuser$/ }).first().click();
    const dialog = page.getByRole("dialog");
    await expect(dialog.getByRole("button", { name: /Simulator Focuser/ })).toBeVisible();
    await dialog.getByText("Not found? Enter an Alpaca address").click();
    for (const size of SIZES) {
      await page.setViewportSize(size);
      await dialog.getByRole("button", { name: "Add", exact: true }).scrollIntoViewIfNeeded();
      expect(await overflow(page)).toEqual([]);
      await shot(page, "alpaca-empty", false);
    }
    expect(await seriousViolations(page)).toEqual([]);

    const host = `127.0.0.1:${(server.address() as AddressInfo).port}`;
    await dialog.getByLabel("Server address").fill(host);
    await dialog.getByLabel("Device number").fill("2");
    // Enter in a field is as good as the button.
    await dialog.getByLabel("Device number").press("Enter");
    await expect(dialog.getByRole("button", { name: /Bare focuser/ })).toBeVisible({ timeout: 15_000 });
    await expect(dialog.getByText(`${host}/api/v1/focuser/2`)).toBeVisible();
    await shot(page, "alpaca-found", false);
    await dialog.getByRole("button", { name: /^Remove / }).click();
    await expect(dialog.getByRole("button", { name: /Bare focuser/ })).toHaveCount(0, { timeout: 15_000 });
    expect((await daemon.api<{ urls: string[] }>("GET", "/devices/alpaca/hosts")).urls).toEqual([]);
  });
});
