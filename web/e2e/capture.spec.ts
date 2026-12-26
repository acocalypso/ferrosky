// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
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

async function shot(page: Page, name: string, fullPage = false) {
  const size = page.viewportSize();
  if (SHOTS) {
    await page.screenshot({ path: `${SHOTS}/${name}-${size?.width}x${size?.height}.png`, fullPage });
  }
}

async function violations(page: Page) {
  await settled(page);
  const result = await new AxeBuilder({ page }).analyze();
  return result.violations
    .filter((v) => v.impact === "serious" || v.impact === "critical")
    .map((v) => `${v.id}: ${v.nodes.map((n) => n.target.join(" ")).join(", ")}`);
}

const overflow = (page: Page) =>
  page.evaluate(() =>
    [...document.querySelectorAll("html, main, main section, main details, main .layout")]
      .filter((e) => e.scrollWidth > e.clientWidth + 1)
      .map((e) => {
        const edge = e.getBoundingClientRect().right;
        const wide = [...e.querySelectorAll("*")].filter((c) => c.getBoundingClientRect().right > edge + 1);
        return `${e.tagName}.${e.className} ${wide.map((c) => `${c.tagName}.${c.className}`).join(" ")}`;
      }),
  );

const prefer = (page: Page, key: string, value: string) =>
  page.addInitScript(([k, v]) => localStorage.setItem(k!, v!), [`ferrosky.${key}`, value]);

const caption = (page: Page) => page.getByTestId("caption");
const start = (page: Page) => page.getByRole("button", { name: "Capture", exact: true });
const abort = (page: Page) => page.getByRole("button", { name: "Abort exposure" });
const running = (daemon: Daemon, kind: string) =>
  daemon
    .api<{ items: unknown[] }>("GET", `/jobs?state=running&kind=${kind}`)
    .then((page) => page.items.length);

test.describe("capture", () => {
  let daemon: Daemon;
  test.beforeAll(async () => {
    // The small sensor needs a dense field for live registration. Match the
    // desktop simulator sky so the test exercises the real star detector.
    daemon = await startDaemon({
      config: { tables: ["[sim.sky]", "starDensityPerSqDeg = 6000.0", "limitingMag = 10.0"] },
    });
    await daemon.api("PUT", "/devices/camera/connection", {});
    await daemon.api("PUT", "/devices/filter-wheel/connection", {});
  });
  test.afterAll(async () => daemon?.stop());

  test("control the sensor temperature directly from capture", async ({ page }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await page.goto(`${daemon.url}/#/capture`);
    await page.getByRole("button", { name: "Cool to target" }).click();
    await expect(page.getByText(/Temperature ramp to/)).toBeVisible();
    await page.getByRole("button", { name: "Cancel ramp" }).click();
    await expect(page.getByText(/Temperature ramp to/)).toBeHidden();
    await expect.poll(() => running(daemon, "camera.cooling")).toBe(0);
    expect(await overflow(page)).toEqual([]);
  });

  test("expose, look, browse and delete", async ({ page }) => {
    await page.setViewportSize(SIZES[0]!);
    const previews: string[] = [];
    page.on("request", (r) => {
      if (r.url().includes("/preview?")) previews.push(r.url());
    });
    await page.goto(`${daemon.url}/#/capture`);
    await expect(start(page)).toBeInViewport();
    await page.getByRole("button", { name: "0.1 s" }).click();
    await start(page).click();
    await expect(caption(page)).toContainText("0.1 s");
    const first = await caption(page).getAttribute("data-image");
    expect(previews.at(-1)).toContain("width=320");

    await page.getByRole("button", { name: "1 s", exact: true }).click();
    await start(page).click();
    await expect(caption(page)).not.toHaveAttribute("data-image", first!);
    await expect(page.getByRole("list", { name: "Images" }).getByRole("button")).toHaveCount(2);
    // Thumbnails load only once they are on the screen.
    await page.getByRole("list", { name: "Images" }).scrollIntoViewIfNeeded();
    await expect(page.getByRole("list", { name: "Images" }).locator("img")).toHaveCount(2);

    await page.getByRole("button", { name: "Previous image" }).click();
    await expect(caption(page)).toHaveAttribute("data-image", first!);
    await page.getByRole("button", { name: "Back to latest" }).click();
    await expect(caption(page)).not.toHaveAttribute("data-image", first!);

    // The stretch sits at the image: the mode in reach, the fine adjustment one press away.
    const stats = page.waitForResponse((r) => r.url().includes("/stats?bins=256"));
    await page.getByRole("button", { name: "Adjust", exact: true }).click();
    expect((await stats).ok()).toBe(true);
    const linear = page.waitForRequest((r) => r.url().includes("stretch=none"));
    await page.getByRole("radio", { name: "Linear" }).or(page.getByRole("button", { name: "Linear" })).click();
    await linear;
    await page.getByRole("region", { name: "Adjust stretch" }).getByRole("button", { name: "Close" }).click();
    await expect(page.getByRole("figure")).toHaveCount(0);

    await page.getByText("Image details").click();
    const download = page.waitForEvent("download");
    await page.getByRole("button", { name: "Download" }).click();
    expect((await download).suggestedFilename()).toMatch(/\.(fits|fit)$/);

    await page.getByRole("button", { name: "Delete" }).click();
    await page.getByRole("dialog").getByRole("button", { name: "Cancel" }).click();
    await expect(page.getByRole("list", { name: "Images" }).getByRole("button")).toHaveCount(2);
    await page.getByRole("button", { name: "Delete" }).click();
    await page.getByRole("dialog").getByRole("button", { name: "Delete" }).click();
    await expect(page.getByRole("list", { name: "Images" }).getByRole("button")).toHaveCount(1);
    await expect(caption(page)).toHaveAttribute("data-image", first!);
  });

  test("a reload keeps the settings and finds the running exposure", async ({ page }) => {
    await page.goto(`${daemon.url}/#/capture`);
    await page.getByRole("button", { name: "30 s", exact: true }).click();
    await page.getByText("Settings", { exact: true }).last().click();
    await page.getByRole("textbox", { name: "Gain" }).fill("77");
    await page.getByRole("textbox", { name: "Gain" }).press("Enter");
    await start(page).click();
    await expect(page.getByRole("progressbar")).toBeVisible();
    await expect(page.getByText(/Exposing, /)).toBeVisible();
    await page.reload();
    await expect(abort(page)).toBeVisible();
    await expect(page.getByRole("textbox", { name: "Exposure time" })).toHaveValue("30");
    await shot(page, "exposing");
    await abort(page).click();
    await expect(start(page)).toBeVisible();
    expect(await running(daemon, "camera.capture")).toBe(0);
    await page.getByText("Settings", { exact: true }).last().click();
    await expect(page.getByRole("textbox", { name: "Gain" })).toHaveValue("77");
  });

  test("live view runs and stops when the screen is left", async ({ page }) => {
    await page.goto(`${daemon.url}/#/capture`);
    await page.getByRole("button", { name: "0.1 s" }).click();
    const frame = page.waitForResponse((r) => r.url().includes("/imaging/live-view/") && r.ok());
    await page.getByRole("button", { name: "Start live view" }).click();
    await frame;
    await expect(page.getByText("Live view is running.")).toBeVisible();
    await expect(start(page)).toHaveAttribute("aria-disabled", "true");
    await shot(page, "live");
    await page.goto(`${daemon.url}/#/`);
    await expect.poll(() => running(daemon, "camera.live-view")).toBe(0);
  });

  test("live stack counts frames, saves and stops", async ({ page }) => {
    const api = await daemon.api<{ paths: Record<string, unknown> }>("GET", "/openapi.json");
    test.skip(!api.paths["/livestack/sessions"], "this ferroskyd has no live stacking");
    await page.goto(`${daemon.url}/#/capture/stack`);
    await page.getByRole("button", { name: "Start live stacking" }).click();
    await expect(page.getByText("waiting for a frame")).toBeVisible();
    await daemon.api("POST", "/imaging/captures", { exposureS: 1, type: "light" });
    await expect(page.getByText("All targets, All filters: running")).toBeVisible({ timeout: 30_000 });
    await shot(page, "stack");
    await shot(page, "stack-full", true);
    await page.getByRole("button", { name: "Save stack" }).click();
    await expect(page.getByText("Stack saved.")).toBeVisible({ timeout: 20_000 });
    await page.getByRole("button", { name: "Stop stacking" }).click();
    await expect(page.getByText("All targets, All filters: stopped")).toBeVisible();
    await page.getByRole("button", { name: "Delete" }).click();
    await page.getByRole("dialog").getByRole("button", { name: "Delete" }).click();
    await expect(page.getByText("No live stack yet")).toBeVisible();
  });

  test("home shows the latest exposure and opens the camera from the image heading", async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 800 });
    await prefer(page, "locale", "en");
    await daemon.api("POST", "/imaging/captures", {
      exposureS: 0.1,
      type: "light",
      targetName: "NGC 7000",
    });
    await page.goto(`${daemon.url}/#/`);
    await expect(page.getByText("NGC 7000", { exact: true })).toBeVisible();
    await expect.poll(() => page.locator("main img").evaluate((img: HTMLImageElement) => img.naturalWidth)).toBeGreaterThan(0);
    await shot(page, "home-exposure");
    expect(await overflow(page)).toEqual([]);
    await page.getByRole("link", { name: "Last image" }).click();
    await expect(caption(page)).toContainText("NGC 7000");
  });

  for (const size of SIZES) {
    for (const theme of ["dark", "night"]) {
      for (const locale of ["en", "de"]) {
        test(`${size.width}x${size.height} ${theme} ${locale}: axe and no overflow`, async ({ page }) => {
          await page.setViewportSize(size);
          await prefer(page, "theme", theme);
          await prefer(page, "locale", locale);
          await daemon.api("POST", "/imaging/captures", {
            exposureS: 0.1,
            type: "light",
            targetName: "Ein sehr langer Zielname ohne Ende NGC 7000 Nordamerikanebel Mosaik 12",
          });
          await page.goto(`${daemon.url}/#/capture`);
          await expect(caption(page)).toBeVisible();
          await page.waitForLoadState("networkidle");
          await shot(page, `capture-${theme}-${locale}`);
          expect(await overflow(page)).toEqual([]);
          expect(await violations(page)).toEqual([]);
          for (const summary of await page.locator("main summary").all()) await summary.click();
          await page.getByRole("button", { name: /^(Adjust|Anpassen)$/ }).click();
          await expect(page.getByRole("figure")).toBeVisible();
          await page.waitForLoadState("networkidle");
          await shot(page, `open-${theme}-${locale}`, true);
          expect(await overflow(page)).toEqual([]);
          expect(await violations(page)).toEqual([]);
        });
      }
    }
  }
});

test.describe("capture without permission or camera", () => {
  let daemon: Daemon;
  test.beforeAll(async () => (daemon = await startDaemon({ login: true })));
  test.afterAll(async () => daemon?.stop());

  test("a read token sees why it cannot expose", async ({ page }) => {
    const { token } = await daemon.api<{ token: string }>("POST", "/system/tokens", {
      name: "reader",
      scope: "read",
    });
    await page.setViewportSize(SIZES[0]!);
    await page.goto(`${daemon.url}/#/capture`);
    await page.getByText("Advanced: access token").click();
    await page.locator('input[name="token"]').fill(token);
    await page.getByRole("button", { name: "Sign in with the token" }).click();
    await expect(page.getByRole("button", { name: "Sign in with the token" })).toHaveCount(0);
    await page.goto(`${daemon.url}/#/capture`);
    await expect(page.getByText("No camera connected.")).toBeVisible();
    await shot(page, "no-camera-read");
    await start(page).click({ force: true });
    await expect(page.getByRole("tooltip", { name: /This needs the control scope/ })).toBeVisible();
    expect(await violations(page)).toEqual([]);
  });
});
