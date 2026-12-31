// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Page } from "@playwright/test";
import { randomUUID } from "node:crypto";
import { startDaemon, type Daemon } from "./daemon";
import { fakeNights, LONG_TARGET } from "./night";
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
    [...document.querySelectorAll("html, main, main section, main ul, dialog[open]")]
      .filter((e) => e.scrollWidth > e.clientWidth + 1)
      .map((e) => `${e.tagName}.${e.className} ${e.scrollWidth}>${e.clientWidth}`),
  );

const prefer = (page: Page, key: string, value: string) =>
  page.addInitScript(([k, v]) => localStorage.setItem(k!, v!), [`ferrosky.${key}`, value]);

type Json = Record<string, unknown>;
const node = (kind: string, extra: Json = {}): Json => ({ id: randomUUID(), kind, ...extra });
const LONG = "Ein sehr langer Zielname ohne Ende NGC 7000 Nordamerikanebel Mosaik Teil 12";

function sequence(items: Json[], name = "M 42"): Json {
  return {
    format: "ferrosky.sequence",
    version: 1,
    root: node("container.root", {
      items: [
        node("container.startArea"),
        node("container.targetArea", {
          items: [node("container.deepSkyObject", { params: { name }, items })],
        }),
        node("container.endArea"),
      ],
    }),
  };
}

const lights = (count: number, exposureS = 2) =>
  node("imaging.takeManyExposures", { params: { exposureS, count, type: "light", save: false } });

const store = (daemon: Daemon, name: string, data: Json) =>
  daemon.api<{ id: string }>("POST", "/sequences", { name, data });

const status = (page: Page) => page.getByTestId("status");
const tab = (page: Page, name: string) =>
  page.getByRole("radio", { name, exact: true }).or(page.getByRole("button", { name, exact: true })).first();
const state = (daemon: Daemon) => daemon.api<{ status: string }>("GET", "/sequencer/state");

test.describe("sequence", () => {
  let daemon: Daemon;
  test.beforeAll(async () => {
    daemon = await startDaemon();
    for (const kind of ["camera", "mount", "filter-wheel", "safety-monitor"]) {
      await daemon.api("PUT", `/devices/${kind}/connection`, {});
    }
  });
  test.afterAll(async () => daemon?.stop());
  test.afterEach(async () => {
    await daemon.api("POST", "/sequencer/stop");
    await expect.poll(async () => (await state(daemon)).status).not.toBe("running");
  });

  test("load, start, follow through a reload, and stop", async ({ page }) => {
    await page.setViewportSize(SIZES[0]!);
    const many = Array.from({ length: 300 }, (_, i) => node("utility.annotation", { params: { text: `n${i}` } }));
    await store(daemon, "Night run", sequence([lights(30), node("plugin.example.wave"), ...many]));
    await daemon.api("POST", "/sequencer/load", sequence([lights(1)]));
    await page.goto(`${daemon.url}/#/sequence/library`);
    await page.getByRole("button", { name: "Load: Night run" }).click();
    await page.getByRole("dialog").getByRole("button", { name: "Load" }).click();
    await expect(status(page)).toHaveText("Ready");

    // The unknown plugin step is refused, with the reason at the step.
    await page.getByRole("button", { name: "Start", exact: true }).click();
    await page.getByRole("dialog").getByRole("button", { name: "Start" }).click();
    await expect(page.getByRole("alert").filter({ hasText: "cannot start" })).toContainText("plugin.example.wave");
    await shot(page, "refused");
    expect((await state(daemon)).status).toBe("ready");
    await page.getByRole("button", { name: "Show the step" }).click();
    const wave = page.getByRole("button", { name: /^plugin\.example\.wave/ });
    await expect(wave).toBeInViewport();
    await shot(page, "refused-tree");
    await wave.click();
    await page.getByRole("dialog").getByRole("button", { name: "Disable" }).click();
    await expect(page.getByRole("dialog").getByText("Saved.")).toBeVisible();
    await page.getByRole("dialog").getByRole("button", { name: "Close" }).click();

    await tab(page, "Run").click();
    await page.getByRole("button", { name: "Start", exact: true }).click();
    await page.getByRole("dialog").getByRole("button", { name: "Start" }).click();
    await expect(status(page)).toHaveText("Running");
    await expect(page.getByText(/^Exposure \d+ of 30$/)).toBeVisible({ timeout: 20_000 });
    await expect(page.getByRole("button", { name: "Stop", exact: true }).last()).toBeInViewport();
    await expect(page.locator("main").getByText("M 42", { exact: true })).toBeVisible();
    await shot(page, "running");
    await shot(page, "running-full", true);

    await page.reload();
    await expect(status(page)).toHaveText("Running");
    await expect(page.getByText(/^Exposure \d+ of 30$/)).toBeVisible({ timeout: 20_000 });
    await tab(page, "Steps").click();
    const current = page.locator('button[aria-current="step"]');
    await expect(current).toContainText("30 × 2 s");
    await expect(current).toBeInViewport();
    await shot(page, "tree-running");

    await tab(page, "Run").click();
    await page.locator("main").getByRole("button", { name: "Stop", exact: true }).click();
    await expect(status(page)).toHaveText("Stopped", { timeout: 20_000 });
    await shot(page, "stopped");
  });

  test("every shipped template loads", async ({ page }) => {
    for (const name of [
      "Single target, LRGB, park at end",
      "Narrowband SHO with autofocus and flip",
      "Calibration flats and darks at end",
    ]) {
      await page.goto(`${daemon.url}/#/sequence/library`);
      await page.getByRole("button", { name: `Load: ${name}` }).click();
      await page.getByRole("dialog").getByRole("button", { name: "Load" }).click();
      await expect(status(page)).toHaveText("Ready");
    }
  });

  test("an edit does not overwrite another client's change", async ({ page }) => {
    const step = lights(30);
    await daemon.api("POST", "/sequencer/load", sequence([step]));
    await page.goto(`${daemon.url}/#/sequence/tree`);
    await page.getByRole("button", { name: /30 × 2 s/ }).click();
    const dialog = page.getByRole("dialog");
    await dialog.getByRole("textbox", { name: "Frames" }).fill("12");
    await daemon.api("PATCH", `/sequencer/nodes/${step.id as string}`, { params: { count: 7 } });
    // The live event reaches the dialog, which holds back the outdated edit.
    await expect(dialog.getByRole("alert")).toContainText("changed by another client");
    await expect(dialog.getByRole("button", { name: "Save" })).toBeDisabled();
    await dialog.getByRole("button", { name: "Show the current values" }).click();
    await expect(dialog.getByRole("textbox", { name: "Frames" })).toHaveValue("7");
    await shot(page, "conflict");

    // Saved before the news arrives: the daemon refuses and the dialog shows the other values.
    let release = () => {};
    const held = new Promise<void>((resolve) => (release = resolve));
    await page.route(/\/api\/v1\/sequencer\/(tree|state)$/, async (route) => {
      await held;
      await route.continue();
    });
    await dialog.getByRole("textbox", { name: "Frames" }).fill("12");
    await daemon.api("PATCH", `/sequencer/nodes/${step.id as string}`, { params: { count: 9 } });
    const refused = page.waitForResponse((r) => r.request().method() === "PATCH" && r.status() === 412);
    await dialog.getByRole("button", { name: "Save" }).click();
    await refused;
    release();
    await expect(dialog.getByRole("textbox", { name: "Frames" })).toHaveValue("9");

    await dialog.getByRole("textbox", { name: "Frames" }).fill("12");
    await dialog.getByRole("button", { name: "Save" }).click();
    await expect(dialog.getByText("Saved.")).toBeVisible();
    const saved = await daemon.api<{ node: { params: { count: number } } }>("GET", `/sequencer/nodes/${step.id as string}`);
    expect(saved.node.params.count).toBe(12);
  });

  test("a target is changed from the catalogue or by coordinates", async ({ page }) => {
    await daemon.api("POST", "/sequencer/load", sequence([lights(1)]));
    await page.goto(`${daemon.url}/#/sequence/tree`);
    await page.getByRole("button", { name: /^Deep-sky target/ }).click();
    const dialog = page.getByRole("dialog");
    await dialog.getByRole("textbox", { name: "Target name" }).fill("M 31");
    await dialog.getByRole("textbox", { name: "Right ascension (J2000)" }).fill("00 42 44");
    await dialog.getByRole("textbox", { name: "Declination (J2000)" }).fill("41 16 09");
    await dialog.getByRole("button", { name: "Save" }).click();
    await expect(dialog.getByText("Saved.")).toBeVisible();
    await shot(page, "target-dialog");
  });

  test("night plan shows why, the plan and the progress, and loads it", async ({ page }) => {
    // Without the filter in the profile the planner leaves the target out.
    const { items } = await daemon.api<{ items: { id: string }[] }>("GET", "/profiles");
    await daemon.api("PATCH", `/profiles/${items[0]!.id}/settings`, {
      filters: [{ id: crypto.randomUUID(), name: "L" }],
    });
    await daemon.api("POST", "/scheduler/projects", {
      name: LONG,
      targets: [
        {
          name: "Polaris field",
          coordinates: { raDeg: 37.95, decDeg: 89.26 },
          goals: [{ filter: "L", exposureS: 60, wanted: 40 }],
        },
      ],
    });
    await page.setViewportSize(SIZES[0]!);
    await page.goto(`${daemon.url}/#/sequence/night`);
    await expect(page.getByRole("heading", { name: LONG })).toBeVisible();
    await expect(page.getByRole("progressbar", { name: /^L/ })).toBeVisible();
    await page.waitForLoadState("networkidle");
    await expect(page.getByRole("listitem").filter({ hasText: "Polaris field" }).first()).toBeVisible();
    await expect(page.getByText("Unknown target")).toHaveCount(0);
    await expect(page.getByText("Moon altitude")).toBeVisible();
    await shot(page, "night", true);
    expect(await overflow(page)).toEqual([]);
    expect(await violations(page)).toEqual([]);
    await page.getByRole("button", { name: "Load night plan" }).click();
    await page.getByRole("dialog").getByRole("button", { name: "Load night plan" }).click();
    await expect(status(page)).toHaveText("Ready");
  });

  test("the example night plan is loaded, saved under a name and deleted", async ({ page }) => {
    await page.setViewportSize(SIZES[0]!);
    await page.goto(`${daemon.url}/#/sequence/night`);
    await page.getByRole("button", { name: "Load example plan" }).click();
    await expect(page.getByRole("heading", { name: "Example night" })).toBeVisible();
    await page.getByRole("textbox", { name: "Name of the plan" }).fill("Winter");
    await page.getByRole("button", { name: "Save current plan" }).click();
    await expect(page.getByText("Winter", { exact: true })).toBeVisible();
    await page.waitForLoadState("networkidle");
    await shot(page, "night-plans", true);
    expect(await overflow(page)).toEqual([]);
    expect(await violations(page)).toEqual([]);
    await page.getByRole("button", { name: "Delete", exact: true }).last().click();
    await page.getByRole("dialog").getByRole("button", { name: "Delete" }).click();
    await expect(page.getByText("Winter", { exact: true })).toHaveCount(0);

    // A project is deleted for good, with its progress.
    await page.getByRole("button", { name: "Delete project Example night" }).click();
    await page.getByRole("dialog").getByRole("button", { name: "Delete" }).click();
    await expect(page.getByRole("heading", { name: "Example night" })).toHaveCount(0);
  });

  for (const size of SIZES) {
    for (const theme of ["dark", "night"]) {
      for (const locale of ["en", "de"]) {
        test(`${size.width}x${size.height} ${theme} ${locale}: axe and no overflow`, async ({ page }) => {
          await page.setViewportSize(size);
          await prefer(page, "theme", theme);
          await prefer(page, "locale", locale);
          const step = lights(120, 300);
          await store(daemon, LONG, sequence([step], LONG));
          await daemon.api(
            "POST",
            "/sequencer/load",
            sequence([lights(500, 2), node("guider.dither"), node("utility.wait", { params: { durationS: 5 } })], LONG),
          );
          await daemon.api("POST", "/sequencer/start", { skipValidation: true });
          await page.goto(`${daemon.url}/#/sequence`);
          const tag = `${theme}-${locale}`;
          await expect(page.getByText(/^(Exposure|Aufnahme) \d+ (of|von) 500$/)).toBeVisible({ timeout: 20_000 });
          await page.waitForLoadState("networkidle");
          await shot(page, `run-${tag}`);
          expect(await overflow(page)).toEqual([]);
          expect(await violations(page)).toEqual([]);
          for (const [route, ready] of [
            ["tree", page.locator('button[aria-current="step"]')],
            ["library", page.getByRole("button", { name: new RegExp(`(Load|Laden): ${LONG}`) }).first()],
            ["night", page.getByRole("heading", { name: /Tonight|Heute Nacht/ })],
          ] as const) {
            await page.goto(`${daemon.url}/#/sequence/${route}`);
            await expect(ready).toBeVisible();
            await page.waitForLoadState("networkidle");
            await shot(page, `${route}-${tag}`);
            expect(await overflow(page)).toEqual([]);
            expect(await violations(page)).toEqual([]);
          }
          await page.goto(`${daemon.url}/#/sequence/tree`);
          await page.locator('button[aria-current="step"]').click();
          await expect(page.getByRole("dialog")).toBeVisible();
          await page.waitForLoadState("networkidle");
          await shot(page, `dialog-${tag}`);
          expect(await overflow(page)).toEqual([]);
          expect(await violations(page)).toEqual([]);
        });
      }
    }
  }
});

test.describe("night reports", () => {
  let daemon: Daemon;
  test.beforeAll(async () => (daemon = await startDaemon()));
  test.afterAll(async () => daemon?.stop());

  test("opens, saves, sends and deletes a night", async ({ page }) => {
    const writes = await fakeNights(page);
    await page.goto(`${daemon.url}/#/sequence/reports`);
    await expect(page.getByRole("heading", { name: "What the time went into" })).toBeVisible();
    await expect(page.getByRole("listitem").filter({ hasText: "Meridian flip" }).first()).toContainText("once");
    await expect(page.getByRole("img", { name: `Sharpest frame, ${LONG_TARGET}` })).toBeVisible();

    const tab = page.waitForEvent("popup");
    await page.getByRole("button", { name: "Open page" }).click();
    await expect((await tab).getByRole("heading", { name: "Report en" })).toBeVisible();
    const download = page.waitForEvent("download");
    await page.getByRole("button", { name: "Save as page" }).click();
    expect((await download).suggestedFilename()).toBe("night-2026-12-30-1830.html");
    await page.getByRole("button", { name: "Send to channels" }).click();
    await expect(page.getByText("Delivered to 1 channels, 0 failed.")).toBeVisible();

    // The focus stays on the button, so the next night is one press away.
    const older = page.getByRole("button", { name: "Older night" });
    await older.press("Enter");
    await expect(page.getByText("This report was written by an older version")).toBeVisible();
    await expect(older).toBeFocused();
    await page.getByRole("button", { name: "Newer night" }).click();
    await page.getByRole("button", { name: "Delete report" }).click();
    await page.getByRole("dialog").getByRole("button", { name: "Delete report" }).click();
    await expect(page.getByText("This report was written by an older version")).toBeVisible();
    expect(writes).toEqual([
      { method: "POST", path: "/reports/newest/send" },
      { method: "DELETE", path: "/reports/newest" },
    ]);
  });

  for (const theme of ["day", "dark", "night"]) {
    test(`${theme} de: axe and no overflow`, async ({ page }) => {
      await fakeNights(page, { sends: false });
      await prefer(page, "theme", theme);
      await prefer(page, "locale", "de");
      for (const [width, height] of [[375, 667], [810, 550], [1900, 1000]] as const) {
        await page.setViewportSize({ width, height });
        await page.goto(`${daemon.url}/#/sequence/reports`);
        await expect(page.getByRole("heading", { name: "Ausrüstung" })).toBeVisible();
        await expect(page.getByText("Zum Versenden eines Berichts fehlt noch ein Kanal", { exact: false }).first()).toBeVisible();
        await page.waitForLoadState("networkidle");
        await shot(page, `reports-${theme}`, true);
        expect(await overflow(page)).toEqual([]);
        expect(await violations(page)).toEqual([]);
      }
    });
  }
});

test.describe("sequence with read access", () => {
  let daemon: Daemon;
  test.beforeAll(async () => (daemon = await startDaemon({ login: true })));
  test.afterAll(async () => daemon?.stop());

  test("sees why it cannot start", async ({ page }) => {
    const { token } = await daemon.api<{ token: string }>("POST", "/system/tokens", {
      name: "reader",
      scope: "read",
    });
    await daemon.api("POST", "/sequencer/load", sequence([lights(3)]));
    await page.setViewportSize(SIZES[0]!);
    await page.goto(`${daemon.url}/#/sequence`);
    await page.getByText("Advanced: access token").click();
    await page.locator('input[name="token"]').fill(token);
    await page.getByRole("button", { name: "Sign in with the token" }).click();
    await expect(page.getByRole("button", { name: "Sign in with the token" })).toHaveCount(0);
    await page.goto(`${daemon.url}/#/sequence`);
    const start = page.getByRole("button", { name: "Start", exact: true });
    await start.click({ force: true });
    await expect(page.getByRole("tooltip", { name: /This needs the control scope/ })).toBeVisible();
    await shot(page, "read-only");
    expect(await violations(page)).toEqual([]);
  });
});
