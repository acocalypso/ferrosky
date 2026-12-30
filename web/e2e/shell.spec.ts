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
const AREAS = ["", "equipment", "capture", "guiding", "polar", "focus", "sequence", "targets", "system"];
const SHOTS = process.env.SHOTS;

const stopButton = (page: Page) => page.getByRole("button", { name: /^(STOP|STOPP)$/ });
const heading = (page: Page) => page.getByRole("heading", { level: 1 });

async function shot(page: Page, name: string) {
  const size = page.viewportSize();
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/${name}-${size?.width}x${size?.height}.png` });
}

async function withTheme(page: Page, theme: string) {
  await page.addInitScript((value) => localStorage.setItem("ferrosky.theme", value), theme);
}

async function seriousViolations(page: Page) {
  await settled(page);
  const result = await new AxeBuilder({ page }).analyze();
  return result.violations
    .filter((v) => v.impact === "serious" || v.impact === "critical")
    .map((v) => `${v.id}: ${v.nodes.map((n) => n.target.join(" ")).join(", ")}`);
}

const overflow = (page: Page) =>
  page.evaluate(() => {
    const wide = [...document.querySelectorAll("html, main, header.bar, nav")].filter(
      (e) => e.scrollWidth > e.clientWidth + 1,
    );
    return wide.map((e) => e.tagName);
  });

test.describe("login", () => {
  let daemon: Daemon;
  test.beforeAll(async () => (daemon = await startDaemon({ login: true })));
  test.afterAll(async () => daemon?.stop());

  test("by token, and a reload keeps the session", async ({ page }) => {
    await page.goto(daemon.url);
    await expect(heading(page)).toHaveText("Set up Ferrosky");
    await page.getByText("Advanced: access token").click();
    await page.getByRole("textbox", { name: "Access token" }).or(page.locator('input[name="token"]')).first().fill("wrong");
    await page.getByRole("button", { name: "Sign in with the token" }).click();
    await expect(page.getByRole("alert")).toBeVisible();
    await page.locator('input[name="token"]').fill(daemon.token);
    await page.getByRole("button", { name: "Sign in with the token" }).click();
    await expect(heading(page)).toHaveText("Home");
    await expect(page.locator("header.bar")).toContainText(daemon.instance);
    await page.reload();
    await expect(heading(page)).toHaveText("Home");
  });

  test("the first device sets the password, the next one signs in with it", async ({ page, browser }) => {
    const fresh = await startDaemon({ login: true });
    try {
      await page.goto(fresh.url);
      await expect(heading(page)).toHaveText("Set up Ferrosky");
      const send = page.getByRole("button", { name: "Set password" });
      await page.locator('input[name="password"]').fill("kurz");
      await send.click();
      await expect(page.getByText("Choose a password with at least 8 characters.")).toBeVisible();
      await page.locator('input[name="password"]').fill("stern klar");
      await page.locator('input[name="repeat"]').fill("stern klat");
      await send.click();
      await expect(page.getByText("The passwords differ.")).toBeVisible();
      await page.locator('input[name="repeat"]').fill("stern klar");
      await page.locator('input[name="repeat"]').press("Enter");
      await expect(heading(page)).toHaveText("Home");

      const second = await (await browser.newContext()).newPage();
      await second.goto(fresh.url);
      await expect(heading(second)).toHaveText("Sign in to Ferrosky");
      await second.locator('input[name="password"]').fill("wolkenlos");
      await second.getByRole("button", { name: "Sign in", exact: true }).click();
      await expect(second.getByRole("alert")).toContainText("The password is wrong.");
      await second.locator('input[name="password"]').fill("stern klar");
      await second.getByRole("button", { name: "Sign in", exact: true }).click();
      await expect(heading(second)).toHaveText("Home");
      await second.context().close();
    } finally {
      await fresh.stop();
    }
  });

  test("a read token explains why it cannot stop", async ({ page }) => {
    const { token } = await daemon.api<{ token: string }>("POST", "/system/tokens", {
      name: "reader",
      scope: "read",
    });
    await page.goto(daemon.url);
    await page.getByText("Advanced: access token").click();
    await page.locator('input[name="token"]').fill(token);
    await page.getByRole("button", { name: "Sign in with the token" }).click();
    await expect(stopButton(page)).toHaveAttribute("aria-disabled", "true");
    await stopButton(page).click({ force: true });
    await expect(page.getByRole("tooltip")).toContainText("read access only");
  });

  for (const size of SIZES) {
    for (const theme of ["day", "dark", "night"]) {
      test(`login page at ${size.width}x${size.height} ${theme}`, async ({ page }) => {
        await page.setViewportSize(size);
        await withTheme(page, theme);
        await page.goto(daemon.url);
        await expect(heading(page)).toBeVisible();
        await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
        await shot(page, `login-${theme}`);
        expect(await overflow(page)).toEqual([]);
        expect(await seriousViolations(page)).toEqual([]);
      });
    }
  }
});

test.describe("shell", () => {
  let daemon: Daemon;
  test.beforeAll(async () => {
    daemon = await startDaemon();
    await daemon.api("PUT", "/devices/camera/connection", {});
  });
  test.afterAll(async () => daemon?.stop());

  for (const size of SIZES) {
    for (const theme of ["day", "dark", "night"]) {
      test(`${size.width}x${size.height} ${theme}: axe and no overflow`, async ({ page }) => {
        await page.setViewportSize(size);
        await withTheme(page, theme);
        await page.goto(daemon.url);
        await expect(page.getByText("Connected devices")).toBeVisible();
        await shot(page, `home-${theme}`);
        expect(await overflow(page)).toEqual([]);
        expect(await seriousViolations(page)).toEqual([]);

        const nav = page.getByRole("navigation", { name: "Areas" });
        const more = nav.getByRole("button", { name: /More|Display/ });
        await more.click();
        await expect(page.getByRole("dialog")).toBeVisible();
        await shot(page, `more-${theme}`);
        expect(await seriousViolations(page)).toEqual([]);
        await page.keyboard.press("Escape");
        for (const area of AREAS.slice(1)) {
          await page.goto(`${daemon.url}/#/${area}`);
          // The heading comes from the shell, everything after it from the loaded screen.
          await expect(page.locator("main > h1 ~ *").first()).toBeVisible();
          await page.waitForLoadState("networkidle");
          expect(await overflow(page), area).toEqual([]);
        }
      });
    }
  }

  test("German at 360x640 does not overflow", async ({ page }) => {
    await page.setViewportSize(SIZES[0]!);
    await page.addInitScript(() => localStorage.setItem("ferrosky.locale", "de"));
    await page.goto(daemon.url);
    await expect(page.getByText("Verbundene Geräte")).toBeVisible();
    await shot(page, "home-de");
    expect(await overflow(page)).toEqual([]);
  });

  test("navigation moves focus to the heading and sets the title", async ({ page }) => {
    await page.setViewportSize(SIZES[0]!);
    await page.goto(daemon.url);
    const nav = page.getByRole("navigation", { name: "Areas" });
    await nav.getByRole("link", { name: "Capture" }).click();
    await expect(heading(page)).toBeFocused();
    await expect(page).toHaveTitle(`Capture - ${daemon.instance} - Ferrosky`);
    await expect(nav.getByRole("link", { name: "Capture" })).toHaveAttribute("aria-current", "page");
    await nav.getByRole("button", { name: "More" }).click();
    await page.getByRole("dialog").getByRole("link", { name: "Guiding" }).click();
    await expect(heading(page)).toHaveText("Guiding");
    await expect(page.getByRole("dialog")).toBeHidden();
  });

  test("night switch persists across a reload", async ({ page }) => {
    await page.goto(daemon.url);
    await page.getByRole("button", { name: "Night mode" }).click();
    await expect(page.locator("html")).toHaveAttribute("data-theme", "night");
    await page.reload();
    await expect(page.locator("html")).toHaveAttribute("data-theme", "night");
  });

  test("first steps lead a new user and can be hidden", async ({ page }) => {
    await page.goto(daemon.url);
    await expect(page.getByRole("heading", { name: "First steps" })).toBeVisible();
    await page.getByRole("link", { name: "Set site" }).click();
    await expect(page.getByRole("heading", { name: "Site and time" })).toBeVisible();
    // Nothing is connected or running: the status bar stays quiet.
    await expect(page.locator("header.bar").getByRole("list")).toHaveCount(0);
    await page.goto(`${daemon.url}/#/`);
    await page.getByRole("button", { name: "Hide", exact: true }).click();
    await page.reload();
    await expect(page.getByRole("heading", { name: "Last image" })).toBeVisible();
    await expect(page.getByRole("heading", { name: "First steps" })).toHaveCount(0);
  });

  test("stop stays usable inside an open dialog", async ({ page }) => {
    await page.goto(daemon.url);
    await page.getByRole("navigation").getByRole("button", { name: /More|Display/ }).click();
    const sent = page.waitForRequest((r) => r.method() === "POST" && r.url().endsWith("/observatory/stop"));
    await page.getByRole("dialog").getByRole("button", { name: "STOP", exact: true }).click();
    await sent;
    await expect(page.getByRole("dialog").getByText(/Everything is stopped|did not fully succeed/)).toBeVisible();
    await shot(page, "stop-in-dialog");
    await page.keyboard.press("Escape");
    await expect(page.locator("header.bar").getByRole("button", { name: "STOP" })).toBeVisible();
  });

  test("STOP can be retried while the first request hangs", async ({ page }) => {
    let attempts = 0;
    let release!: () => void;
    const stalled = new Promise<void>((resolve) => (release = resolve));
    await page.route("**/observatory/stop", async (route) => {
      if (++attempts === 1) {
        await stalled;
        await route.abort();
      } else {
        await route.continue();
      }
    });
    try {
      await page.goto(daemon.url);
      await stopButton(page).click();
      await expect(page.getByText(/press STOP again/)).toBeVisible({ timeout: 10_000 });
      expect(attempts).toBe(1);
      await stopButton(page).click();
      await expect(page.getByText("Everything is stopped.")).toBeVisible({ timeout: 20_000 });
      expect(attempts).toBe(2);
    } finally {
      release();
    }
  });

  test("stop cancels a running exposure", async ({ page }) => {
    const api = await daemon.api<{ paths: Record<string, unknown> }>("GET", "/openapi.json");
    test.skip(!api.paths["/observatory/stop"], "this ferroskyd is older than POST /observatory/stop");
    await page.goto(daemon.url);
    await expect(page.getByText("Connected devices")).toBeVisible();
    const job = await daemon.api<{ id: string }>("POST", "/imaging/captures", { exposureS: 30, type: "light" });
    await expect(page.locator("header.bar")).toContainText("Capturing");
    await stopButton(page).click();
    await expect(page.getByText("Everything is stopped.")).toBeVisible({ timeout: 20_000 });
    const after = await daemon.api<{ state: string }>("GET", `/jobs/${job.id}`);
    expect(after.state).toBe("cancelled");
  });

  test("a sequence prompt survives a reload and can be answered", async ({ page }) => {
    const node = (kind: string, params: object, items: object[] = []) => ({
      id: crypto.randomUUID(),
      kind,
      params,
      items,
    });
    await daemon.api("POST", "/sequencer/load", {
      format: "ferrosky.sequence",
      version: 1,
      root: node("container.sequential", {}, [node("utility.messageBox", { text: "Is the cover off?" })]),
    });
    await page.goto(daemon.url);
    await daemon.api("POST", "/sequencer/start", {});
    const dialog = page.getByRole("dialog");
    await expect(dialog).toContainText("Is the cover off?");
    await page.reload();
    await expect(dialog).toContainText("Is the cover off?");
    await expect(dialog.getByRole("button", { name: "STOP", exact: true })).toBeVisible();
    await shot(page, "prompt");
    await dialog.getByRole("button", { name: "Continue sequence" }).click();
    await expect(dialog).toBeHidden();
    await expect(page.locator("header.bar")).toContainText("Sequence finished");
  });

  test("a prompt answered elsewhere disappears", async ({ page }) => {
    await page.goto(daemon.url);
    await daemon.api("POST", "/sequencer/reset", {});
    await daemon.api("POST", "/sequencer/start", {});
    await expect(page.getByRole("dialog")).toContainText("Is the cover off?");
    const [prompt] = await daemon.api<{ id: string }[]>("GET", "/prompts");
    await daemon.api("POST", `/prompts/${prompt!.id}/answer`, { option: 0 });
    await expect(page.getByRole("dialog")).toBeHidden();
  });
});

test("a killed daemon shows offline and recovers by itself", async ({ page }) => {
  const daemon = await startDaemon();
  try {
    await page.goto(daemon.url);
    await expect(page.getByText("Connected devices")).toBeVisible();
    await daemon.kill();
    await expect(page.getByText("Offline. The data shown")).toBeVisible();
    await expect(page.getByText("Connected devices")).toBeVisible();
    for (const size of SIZES) {
      await page.setViewportSize(size);
      await shot(page, "offline");
      expect(await overflow(page)).toEqual([]);
    }
    await stopButton(page).click();
    await expect(page.getByText("Stop did not fully succeed")).toBeVisible();
    await daemon.restart();
    await expect(page.getByText("Offline. The data shown")).toBeHidden({ timeout: 30_000 });
  } finally {
    await daemon.stop();
  }
});

test("an open phone keyboard leaves the room of the areas to the search", async ({ page }) => {
  const daemon = await startDaemon();
  try {
    await page.setViewportSize({ width: 411, height: 866 });
    await page.goto(`${daemon.url}/#/atlas`);
    const areas = page.getByRole("navigation", { name: "Areas" });
    await expect(areas).toBeVisible();
    await page.getByRole("button", { name: "Find an object" }).click();
    // The keyboard of Android shrinks the page to about this height.
    await page.setViewportSize({ width: 411, height: 578 });
    await expect(page.getByRole("searchbox").or(page.getByRole("textbox")).first()).toBeFocused();
    await expect(areas).toBeHidden();
    await shot(page, "keyboard");
    await page.setViewportSize({ width: 411, height: 866 });
    await expect(areas).toBeVisible();
  } finally {
    await daemon.stop();
  }
});

test("the production build has no gallery and no inline script", async ({ page }) => {
  const daemon = await startDaemon();
  try {
    const scripts: string[] = [];
    await page.goto(`${daemon.url}/#/dev/gallery`);
    await expect(heading(page)).toHaveText("Page not found");
    scripts.push(...(await page.locator("script:not([src])").allTextContents()));
    expect(scripts).toEqual([]);
  } finally {
    await daemon.stop();
  }
});

test.describe("a daemon with a wrong clock", () => {
  let daemon: Daemon;
  test.beforeAll(async () => (daemon = await startDaemon()));
  test.afterAll(async () => daemon?.stop());

  test("says so and takes the clock of this device", async ({ page }) => {
    const utc = new Date(Date.now() - 10 * 86_400_000).toISOString();
    const set = await page.request.post(`${daemon.url}/api/v1/system/time/sync`, {
      data: { source: "client", utc, force: true },
    });
    expect(set.ok()).toBe(true);
    await page.setViewportSize({ width: 360, height: 640 });
    await page.goto(daemon.url);
    const notice = page.getByRole("status").filter({ hasText: "about 10 days behind" });
    await expect(notice).toBeVisible();
    expect(await overflow(page)).toEqual([]);
    expect(await seriousViolations(page)).toEqual([]);
    await shot(page, "clock");
    await page.getByRole("button", { name: "Use the clock of this device" }).click();
    await expect(notice).toBeHidden();
    const time = (await (await page.request.get(`${daemon.url}/api/v1/system/time`)).json()) as { utc: string };
    expect(Math.abs(Date.parse(time.utc) - Date.now())).toBeLessThan(5000);
  });
});

test.describe("version in the bar", () => {
  let daemon: Daemon;
  test.beforeAll(async () => (daemon = await startDaemon()));
  test.afterAll(async () => daemon?.stop());

  for (const [width, height] of [
    [360, 740],
    [740, 360],
    [810, 550],
    [1900, 1000],
  ] as const) {
    test(`is there at ${width}x${height}, and a newer one leads to the updates`, async ({ page }) => {
      await page.setViewportSize({ width, height });
      const { version } = await daemon.api<{ version: string }>("GET", "/system/info");
      const bar = page.locator("header.bar");
      await page.goto(daemon.url);
      await expect(bar.getByText(version)).toBeVisible();
      await expect(bar.getByRole("link", { name: /is available/ })).toHaveCount(0);

      const state = await daemon.api<object>("GET", "/system/update");
      const available = { version: "99.12.10", published: "2026-12-29T10:00:00Z", changes: [] };
      await page.route("**/api/v1/system/update", (route) => route.fulfill({ json: { ...state, available } }));
      for (const theme of ["day", "dark", "night"]) {
        await withTheme(page, theme);
        await page.reload();
        const link = bar.getByRole("link", { name: "Ferrosky 99.12.10 is available." });
        await expect(link).toBeVisible();
        await expect(bar.getByText(version)).toBeVisible();
        await expect(bar.getByRole("button", { name: "STOP" })).toBeVisible();
        expect(await overflow(page)).toEqual([]);
        const box = await link.boundingBox();
        expect(Math.min(box?.width ?? 0, box?.height ?? 0)).toBeGreaterThanOrEqual(44);
        await shot(page, `version-${theme}`);
      }
      expect(await seriousViolations(page)).toEqual([]);
      await bar.getByRole("link", { name: /is available/ }).click();
      await expect(page).toHaveURL(/#\/system\/update$/);
    });
  }
});
