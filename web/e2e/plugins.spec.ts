// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
//
// Panels of plugins against a real daemon (see e2e/daemon.ts) with fake plugin routes: every item
// type, at phone and desktop width, without horizontal scrolling.
import { expect, test, type Page, type Route } from "@playwright/test";
import { startDaemon, type Daemon } from "./daemon";

const SHOTS = process.env.SHOTS;
const LONG = "Sternenzaehler-mit-einem-sehr-langen-Namen-ohne-Ende-und-ohne-Leerzeichen";
const PNG = Buffer.from(
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==",
  "base64",
);

const items = [
  { type: "text", text: `Turn the ring until the angle fits. ${LONG}` },
  { type: "value", label: "Angle", unit: "deg", decimals: 1, source: { route: "/state", pointer: "/angle" } },
  {
    type: "chart",
    title: "Error",
    series: [{ label: "Error", source: { route: "/state", pointer: "/errors" } }],
  },
  {
    type: "table",
    title: "Stars",
    source: { route: "/state", pointer: "/stars" },
    columns: [
      { title: "Star", pointer: "/name" },
      { title: "Flux", pointer: "/flux" },
    ],
  },
  { type: "image", label: "Field", route: "/field.png" },
  { type: "button", label: "Reset", route: "/reset", confirm: "Forget the angle?" },
  {
    type: "form",
    title: "Target",
    route: "/target",
    submit: "Apply",
    schema: {
      type: "object",
      properties: {
        angle: { type: "number", title: "Target angle", default: 12.5 },
        fast: { type: "boolean", title: "Fast", default: true },
        mode: { enum: ["coarse", "fine"], title: "Mode" },
        note: { type: "string", title: "Note" },
      },
    },
  },
  { type: "hologram", beam: 1 },
];

const json = (route: Route, body: unknown, status = 200) =>
  route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });

/** One plugin with the same panel at every place. Returns the recorded writes. */
async function fakePlugin(page: Page) {
  const writes: { method: string; path: string; body: unknown }[] = [];
  await page.route("**/api/v1/system/capabilities", async (route) => {
    const response = await route.fetch();
    await json(route, { ...((await response.json()) as object), pluginsAvailable: true });
  });
  await page.route(/\/api\/v1\/plugins(\/.*)?$/, (route) => {
    const request = route.request();
    const path = new URL(request.url()).pathname.replace("/api/v1", "");
    if (path === "/plugins") {
      return json(route, {
        items: [
          {
            id: "framering",
            name: `Frame Ring ${LONG}`,
            version: "1.0.0",
            enabled: true,
            state: { state: "running", crashes: 0 },
            registered: { panels: ["rig", "image", "tools"], routes: [], instructions: [] },
          },
        ],
      });
    }
    if (path === "/plugins/framering/ui") {
      const panel = (id: string, placement: string) => ({ id, title: `Framing ${id}`, placement, items });
      return json(route, {
        id: "framering",
        panels: [panel("rig", "rigTab"), panel("image", "imagingSide"), panel("tools", "toolsPage")],
      });
    }
    if (request.method() !== "GET") {
      writes.push({ method: request.method(), path, body: request.postDataJSON() as unknown });
      return json(route, {});
    }
    if (path.endsWith("/field.png")) return route.fulfill({ contentType: "image/png", body: PNG });
    return json(route, {
      angle: 41.26,
      errors: [3, 1, 2],
      stars: Array.from({ length: 205 }, (_, i) => ({ name: i === 0 ? LONG : `Star ${i}`, flux: i + 0.5 })),
    });
  });
  return writes;
}

const overflow = (page: Page) =>
  page.evaluate(() =>
    [...document.querySelectorAll("html, main, .plugin-panels, .plugin-panels .card, .plugin-panels .item")]
      .filter((e) => e.scrollWidth > e.clientWidth + 1)
      .map((e) => `${e.tagName}.${e.className}`),
  );

test.describe("plugin panels", () => {
  let daemon: Daemon;
  test.beforeAll(async () => {
    daemon = await startDaemon();
  });
  test.afterAll(async () => {
    await daemon?.stop();
  });

  for (const size of [
    { width: 390, height: 844 },
    { width: 1280, height: 800 },
  ]) {
    test(`every item at ${size.width} px, on every screen`, async ({ page }) => {
      await fakePlugin(page);
      await page.setViewportSize(size);
      await page.addInitScript(() => localStorage.setItem("ferrosky.theme", "night"));
      for (const [hash, id] of [
        ["equipment", "rig"],
        ["capture", "image"],
        ["plugin/framering", "tools"],
      ]) {
        await page.goto(`${daemon.url}/#/${hash}`);
        const panel = page.getByRole("region", { name: `Framing ${id}` });
        // Below the fold nothing is read until the panel comes on the screen.
        await panel.scrollIntoViewIfNeeded();
        await expect(panel.getByText("41.3")).toBeVisible();
        await expect(panel.getByRole("cell", { name: "Star 1", exact: true })).toBeVisible();
        await expect(panel.getByText("200 of 205 rows.")).toBeVisible();
        await expect(panel.getByRole("img", { name: "Field" })).toBeVisible();
        await expect(panel.locator("canvas")).toBeVisible();
        await expect(panel.getByRole("button", { name: "Apply" })).toBeVisible();
        await expect(panel.getByText(/does not know \(hologram\)/)).toBeVisible();
        expect(await overflow(page)).toEqual([]);
        if (SHOTS) await page.screenshot({ path: `${SHOTS}/plugins-${id}-${size.width}.png`, fullPage: true });
        await panel.getByRole("button", { name: "Apply" }).scrollIntoViewIfNeeded();
        expect(await overflow(page)).toEqual([]);
        if (SHOTS) await page.screenshot({ path: `${SHOTS}/plugins-${id}-form-${size.width}.png` });
      }
    });
  }

  test("a plugin with a page has an entry in the navigation", async ({ page }) => {
    await fakePlugin(page);
    const entry = page.getByRole("link", { name: `Frame Ring ${LONG}` });
    const shot = async (name: string) => {
      if (SHOTS) await page.screenshot({ path: `${SHOTS}/plugins-entry-${name}.png` });
    };
    for (const [width, height] of [
      [1280, 800],
      [1000, 700],
    ] as const) {
      await page.setViewportSize({ width, height });
      await page.goto(`${daemon.url}/#/`);
      await entry.click();
      await expect(page).toHaveURL(/#\/plugin\/framering$/);
      await expect(entry).toHaveAttribute("aria-current", "page");
      await expect(page.getByRole("heading", { level: 1 })).toContainText("Frame Ring");
      await expect(page.getByRole("region", { name: "Framing tools" })).toBeVisible();
      expect(await overflow(page)).toEqual([]);
      await shot(`${width}`);
    }
    // A phone has it behind "More", like the other areas that do not fit.
    await page.setViewportSize({ width: 390, height: 844 });
    await page.goto(`${daemon.url}/#/`);
    await page.getByRole("button", { name: "More" }).click();
    await expect(entry).toBeVisible();
    await shot("390");
    await entry.click();
    await expect(page.getByRole("region", { name: "Framing tools" })).toBeVisible();
    await expect(page.getByRole("dialog")).toHaveCount(0);
    // A page of a plugin that does not run says so and leads on.
    await page.goto(`${daemon.url}/#/plugin/other`);
    await expect(page.getByText("This plugin is not running right now")).toBeVisible();
    await page.getByRole("button", { name: "Manage plugins" }).click();
    await expect(page).toHaveURL(/#\/system\/plugins$/);
  });

  test("a button asks first and a form sends every field", async ({ page }) => {
    const writes = await fakePlugin(page);
    await page.goto(`${daemon.url}/#/plugin/framering`);
    const panel = page.getByRole("region", { name: "Framing tools" });
    await panel.getByRole("button", { name: "Reset" }).click();
    await expect(page.getByRole("dialog")).toContainText("Forget the angle?");
    await page.getByRole("dialog").getByRole("button", { name: "Cancel" }).last().click();
    expect(writes).toEqual([]);
    await panel.getByRole("button", { name: "Reset" }).click();
    await page.getByRole("dialog").getByRole("button", { name: "Reset" }).click();
    await expect(panel.getByText("Done.")).toBeVisible();
    const note = panel.getByRole("textbox", { name: "Note" });
    await note.fill("east");
    await panel.getByRole("button", { name: "Apply" }).click();
    await expect.poll(() => writes.length).toBe(2);
    expect(writes).toEqual([
      { method: "POST", path: "/plugins/framering/api/reset", body: null },
      { method: "POST", path: "/plugins/framering/api/target", body: { angle: 12.5, fast: true, note: "east" } },
    ]);
  });

  test("a read token sees the panel but cannot use it", async ({ page }) => {
    const writes = await fakePlugin(page);
    await page.route("**/api/v1/system/principal", async (route) => {
      const response = await route.fetch();
      await json(route, { ...((await response.json()) as object), scope: "read" });
    });
    await page.goto(`${daemon.url}/#/plugin/framering`);
    const panel = page.getByRole("region", { name: "Framing tools" });
    await expect(panel.getByRole("button", { name: "Apply" })).toHaveAttribute("aria-disabled", "true");
    await expect(panel.getByRole("button", { name: "Reset" })).toHaveAttribute("aria-disabled", "true");
    await expect(panel.getByRole("textbox", { name: "Note" })).toBeDisabled();
    await panel.getByRole("button", { name: "Reset" }).click({ force: true });
    await expect(page.getByRole("dialog")).toHaveCount(0);
    expect(writes).toEqual([]);
  });
});
