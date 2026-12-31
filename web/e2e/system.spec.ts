// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
//
// Routes that the daemon copy may not have yet are tested twice: against the daemon where it has
// them, and against answers of the documented shape ("fake routes").
import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Page, type Route } from "@playwright/test";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { startDaemon, type Daemon } from "./daemon";
import { settled } from "./settled";

const SIZES = [
  { width: 360, height: 640 },
  { width: 640, height: 360 },
  { width: 1280, height: 800 },
];
const SHOTS = process.env.SHOTS;
const LONG = "Raspberry-Pi-auf-der-Terrasse-mit-einem-sehr-langen-Namen-ohne-Ende";

async function shot(page: Page, name: string) {
  const size = page.viewportSize();
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/${name}-${size?.width}x${size?.height}.png`, fullPage: true });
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
    [...document.querySelectorAll("html, main, main section, main details, main .layout, main li")]
      .filter((e) => e.scrollWidth > e.clientWidth + 1)
      .map((e) => `${e.tagName}.${e.className}`),
  );

const prefer = (page: Page, key: string, value: string) =>
  page.addInitScript(([k, v]) => localStorage.setItem(k!, v!), [`ferrosky.${key}`, value]);

async function has(daemon: Daemon, path: string): Promise<boolean> {
  const api = await daemon.api<{ paths: Record<string, unknown> }>("GET", "/openapi.json");
  return path in api.paths;
}

/** A small 16 bit FITS file. */
function fits(width = 64, height = 48): Buffer {
  const card = (k: string, v: string) => `${k.padEnd(8)}= ${v.padStart(20)}`.padEnd(80);
  const header = [
    card("SIMPLE", "T"),
    card("BITPIX", "16"),
    card("NAXIS", "2"),
    card("NAXIS1", String(width)),
    card("NAXIS2", String(height)),
    card("BZERO", "32768"),
    card("BSCALE", "1"),
    "END".padEnd(80),
  ].join("");
  const data = Buffer.alloc(Math.ceil((width * height * 2) / 2880) * 2880);
  for (let i = 0; i < width * height; i += 1) data.writeInt16BE((i * 37) % 30000, i * 2);
  return Buffer.concat([Buffer.from(header.padEnd(2880)), data]);
}

const UPDATE = {
  installedVersion: "0.3.0",
  configured: true,
  daily: true,
  channel: "beta",
  checkedAt: "2027-01-05T18:00:00Z",
  method: "daemon",
  available: {
    version: "0.4.0",
    published: "2027-01-04T12:00:00Z",
    sizeBytes: 48_000_000,
    page: "https://github.com/acocalypso/ferrosky/releases/tag/v0.4.0",
    changes: [
      { version: "0.4.0", notes: "### Added\n\n- **Lucky imaging** for planets, see [the guide](docs/x.md).\n- <img src=x> stays text" },
      { version: "0.3.1", notes: "### Fixed\n\n- A long line about the guiding calibration near the pole of the sky\n  that goes on in the next line." },
    ],
  },
};

async function signIn(page: Page, daemon: Daemon, token: string) {
  await page.goto(`${daemon.url}/#/system`);
  await page.getByText("Advanced: access token").click();
  await page.locator('input[name="token"]').fill(token);
  await page.getByRole("button", { name: "Sign in with the token" }).click();
  await expect(page.getByRole("navigation", { name: "System areas" })).toBeVisible();
}

const tokenOf = async (daemon: Daemon, scope: string) =>
  (await daemon.api<{ token: string }>("POST", "/system/tokens", { name: `e2e-${scope}`, scope })).token;

const json = (route: Route, body: unknown, status = 200) =>
  route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });

const job = (kind: string, state: string, extra: Record<string, unknown> = {}) => ({
  id: "01900000-0000-7000-8000-000000000001",
  kind,
  state,
  progress: { fraction: null, message: null },
  resources: [],
  createdAt: "2026-12-22T01:00:00.000Z",
  startedAt: "2026-12-22T01:00:00.000Z",
  finishedAt: null,
  result: null,
  error: null,
  ...extra,
});

const STEPS = [
  { step: "stop_sequence", status: "skipped", message: "no sequence is running" },
  { step: "park_mount", status: "done", message: "the mount is parked" },
  { step: "close_dome", status: "failed", message: "the shutter does not report closed" },
];

/** Answers for routes the daemon copy lacks. Returns the recorded writes. */
async function fakeRoutes(page: Page) {
  const writes: { method: string; path: string; body: unknown; match: string | undefined }[] = [];
  let channels = [
    {
      id: "c1",
      name: `${LONG}-Kanal`,
      enabled: true,
      etag: '"e1"',
      rules: ["sequenceFailed"],
      target: "ntfy.sh",
      settings: { kind: "ntfy", server: "https://ntfy.sh", topic: "sterne", token: { set: true } },
    },
  ];
  let reports = { language: "en", savePage: true, attachPage: true };
  let secured = false;
  await page.route("**/api/v1/system/capabilities", async (route) => {
    const response = await route.fetch();
    await json(route, {
      ...((await response.json()) as object),
      pluginsAvailable: true,
      notificationChannels: ["ntfy", "pushover", "discord", "webhook", "email"],
    });
  });
  const record = (route: Route) => {
    const request = route.request();
    const path = new URL(request.url()).pathname.replace("/api/v1", "");
    writes.push({
      method: request.method(),
      path,
      body: request.postDataJSON() as unknown,
      match: request.headers()["if-match"],
    });
    return path;
  };
  await page.route("**/api/v1/observatory/secure", async (route) => {
    record(route);
    secured = true;
    await json(route, job("observatory.secure", "running"), 202);
  });
  await page.route("**/api/v1/jobs?kind=observatory.secure*", (route) =>
    json(route, {
      items: secured
        ? [job("observatory.secure", "failed", {
            error: {
              type: "x",
              title: "x",
              status: 500,
              code: "driver-error",
              reason: "observatory-step-failed",
              reasonArgs: { steps: "close_dome" },
              steps: STEPS,
            },
          })]
        : [],
      nextCursor: null,
    }),
  );
  await page.route("**/api/v1/notifications/**", async (route) => {
    const path = new URL(route.request().url()).pathname.replace("/api/v1", "");
    const method = route.request().method();
    if (path === "/notifications/deliveries") return json(route, { items: [], nextCursor: null, counters: {} });
    if (path === "/notifications/report-settings") {
      if (method === "PUT") {
        record(route);
        reports = route.request().postDataJSON() as typeof reports;
      }
      return json(route, reports);
    }
    if (method === "GET") return json(route, { items: channels });
    record(route);
    if (path.endsWith("/test")) {
      return json(route, job("notifications.test", "succeeded"), 202);
    }
    if (method === "DELETE") {
      channels = [];
      return route.fulfill({ status: 204 });
    }
    const body = route.request().postDataJSON() as { name: string; enabled?: boolean };
    if (method === "PUT") channels = [{ ...channels[0]!, enabled: body.enabled ?? true }];
    return json(route, channels[0] ?? {}, method === "POST" ? 201 : 200);
  });
  let confirmed = false;
  await page.route("**/api/v1/site/sync", async (route) => {
    record(route);
    confirmed = (route.request().postDataJSON() as { confirm: boolean }).confirm;
    if (!confirmed) {
      return route.fulfill({
        status: 409,
        contentType: "application/problem+json",
        body: JSON.stringify({
          status: 409,
          code: "invalid-state",
          title: "x",
          reason: "site-far-move-unconfirmed",
          reasonArgs: { distanceKm: "342.0", limitKm: "10.0" },
        }),
      });
    }
    return json(
      route,
      job("site.sync", "succeeded", { result: { changed: true, distanceKm: 342, etag: "x" } }),
      202,
    );
  });
  await page.route("**/api/v1/system/time/sync", (route) => {
    record(route);
    return json(route, { applied: "offset", source: "client", deltaS: 4.2, offsetS: 4.2, utc: new Date().toISOString() });
  });
  let pluginState = "stopped";
  const entry = (id: string, installed: string | null) => ({
    id, repository: `https://example.org/${id}`, owner: "someone", description: `Zählt Sterne ${LONG}`, categories: [],
    license: "MIT", trust: "catalog", installed,
    releases: [{ version: "1.3.0", ferrosky: ">=0.2", protocol: 1, targets: [], compatible: true }],
  });
  await page.route(/\/api\/v1\/system\/update$/, (route) => route.fulfill({ json: UPDATE }));
  await page.route(/\/api\/v1\/plugins(\/.*)?$/, (route) => {
    const path = new URL(route.request().url()).pathname;
    if (path.endsWith("/catalog")) {
      return json(route, {
        cached: true, verified: true, url: "https://example.org", generatedAt: "2026-12-20T10:00:00Z",
        entries: [entry("star-counter", "1.2.3"), entry("sky-quality", null)],
      });
    }
    if (route.request().method() === "POST") {
      record(route);
      pluginState = path.endsWith("/start") ? "running" : "stopped";
      return json(route, {});
    }
    return json(route, {
      items: [{
        id: "star-counter", name: `Sternenzähler ${LONG}`, version: "1.2.3", previousVersion: "1.2.2", enabled: true, inUse: false,
        license: "MIT", repository: "https://example.org/a", trust: "unlisted", scope: "control",
        state: { state: pluginState, crashes: 0 }, health: null,
        permissions: { network: true, frameStream: true, devices: ["camera", "filterWheel"], routes: [] },
        extensions: { instructions: [{ kind: "count", name: `Zählen ${LONG}`, description: "" }], triggers: [], settings: false, panels: 0 },
      }],
    });
  });
  return writes;
}

test.describe("system", () => {
  let daemon: Daemon;
  let shared: string;

  test.beforeAll(async () => {
    shared = await mkdtemp(join(tmpdir(), "ferrosky-web-files-"));
    await mkdir(join(shared, "M 31"));
    await writeFile(join(shared, "M 31", `Light_${LONG}_300s_0001.fits`), fits());
    await writeFile(join(shared, "M 31", "notes.txt"), "seeing");
    daemon = await startDaemon({
      config: { tables: ["[files.roots]", `lights = ${JSON.stringify(shared.replaceAll("\\", "/"))}`] },
    });
    await daemon.api("PUT", "/devices/camera/connection", {});
    await daemon.api("PUT", "/devices/mount/connection", {});
  });
  test.afterAll(async () => {
    await daemon?.stop();
    if (shared) await rm(shared, { recursive: true, force: true });
  });

  test("overview shows the daemon and leads to the parts", async ({ page }) => {
    await page.setViewportSize(SIZES[0]!);
    await page.goto(`${daemon.url}/#/system`);
    await expect(page.getByText(daemon.instance, { exact: true })).toBeVisible();
    await expect(page.getByText(/ free of /).first()).toBeVisible();
    await expect(page.getByRole("link", { name: "Safety", exact: true })).toBeInViewport();
    await page.getByRole("link", { name: "Jobs" }).click();
    await expect(page.getByRole("heading", { level: 2, name: "Jobs" })).toBeVisible();
    await page.getByRole("link", { name: "← System" }).click();
    await expect(page.getByText(daemon.instance, { exact: true })).toBeVisible();
  });

  test("a problem report is saved as a zip", async ({ page }) => {
    await page.goto(`${daemon.url}/#/system`);
    await page.getByRole("link", { name: "Report a problem" }).click();
    await page.getByText(/files, /).click();
    await expect(page.getByText("sequence.json").or(page.getByText("updates.json")).first()).toBeVisible();
    await expect(page.getByText(/^logs\/activity\./).first()).toBeVisible();
    const download = page.waitForEvent("download");
    await page.getByRole("button", { name: "Save bundle" }).click();
    expect((await download).suggestedFilename()).toMatch(/^ferrosky-diagnostics-.*\.zip$/);
  });

  test("a running job survives a reload, can be cancelled, and failures are listed", async ({ page }) => {
    await daemon.api("POST", "/imaging/captures", { exposureS: 120, type: "light" });
    await page.goto(`${daemon.url}/#/system/jobs`);
    const cancel = page.getByRole("button", { name: "Cancel: Capturing" });
    await expect(cancel).toBeVisible();
    await page.reload();
    await shot(page, "jobs");
    await cancel.click();
    await expect(cancel).toHaveCount(0);
    await expect(page.getByText("Cancelled").first()).toBeVisible();

    await daemon.api("PUT", "/devices/focuser/connection", { deviceId: "sim:no-such-focuser" }).catch(() => null);
    await expect(page.getByText("Failed", { exact: true })).toBeVisible();
    await page.goto(`${daemon.url}/#/system/events`);
    await expect(page.getByText("Failed: Connecting")).toBeVisible();
    await page.reload();
    await expect(page.getByText("Failed: Connecting")).toBeVisible();
    await shot(page, "events");
  });

  test("settings are saved at once, undone, and refused at the field", async ({ page }) => {
    const latitude = async () => (await daemon.api<{ latitudeDeg: number }>("GET", "/site")).latitudeDeg;
    await page.goto(`${daemon.url}/#/system/settings`);
    const field = page.getByRole("textbox", { name: "Latitude" });
    await field.fill("52.5");
    await field.press("Enter");
    await expect.poll(latitude).toBe(52.5);
    await page.getByRole("button", { name: "Undo" }).click();
    await expect.poll(latitude).toBe(48.137);
    await expect(field).toHaveValue("48.137");
    await field.fill("52.5");
    await field.press("Enter");
    await expect.poll(latitude).toBe(52.5);
    await page.reload();
    await expect(field).toHaveValue("52.5");

    await page.getByRole("navigation", { name: "Settings" }).getByRole("link", { name: "Saving images" }).click();
    const template = page.getByRole("textbox", { name: /light/i }).first();
    await template.fill("{bogus}_{frame:04}");
    await template.press("Enter");
    await expect(template).toHaveAttribute("aria-invalid", "true");
    await expect(template).toHaveValue("{bogus}_{frame:04}");
    await shot(page, "settings-refused");
  });

  test("a notification channel is refused at its fields and then saved", async ({ page }) => {
    await page.goto(`${daemon.url}/#/system/notifications`);
    await page.getByText("Add channel", { exact: true }).click();
    await page.getByLabel("Name", { exact: true }).fill("Phone");
    await page.getByLabel(/^Server/).fill("ntfy.sh");
    await page.getByLabel(/^Topic/).fill("my topic");
    await page.getByRole("button", { name: "Save channel" }).click();
    await expect(page.getByText("Use 1 to 64 letters, digits, hyphens or underscores.")).toBeVisible();
    await expect(page.getByText("Enter a complete address that starts with http:// or https://.")).toBeVisible();
    await expect(page.getByLabel(/^Topic/)).toHaveValue("my topic");
    await page.getByLabel(/^Server/).fill("https://ntfy.sh");
    await page.getByLabel(/^Topic/).fill("my-topic");
    await page.getByRole("button", { name: "Save channel" }).click();
    await expect(page.getByRole("heading", { name: "Phone" })).toBeVisible();
  });

  test("every settings page opens at every size", async ({ page }) => {
    const pages = ["telescope", "guiding", "solvers", "planning", "planetarium", "combined", "logging", "camera", "mount", "filterWheel"];
    for (const size of SIZES) {
      await page.setViewportSize(size);
      for (const name of pages) {
        await page.goto(`${daemon.url}/#/system/settings/${name}`);
        await expect(page.locator(".layout .page .card").first()).toBeVisible();
        await expect(page.locator(".layout .fs-skeleton")).toHaveCount(0);
        for (const more of await page.locator(".layout .page details:not([open]) > summary").all()) await more.click();
        const overflow = await page.evaluate(() => document.documentElement.scrollWidth - innerWidth);
        expect(overflow, `${name} ${size.width}`).toBeLessThanOrEqual(0);
        await shot(page, `settings-${name}-${size.width}`);
      }
    }
  });

  test("files are browsed, previewed and downloaded", async ({ page }) => {
    await page.setViewportSize(SIZES[0]!);
    await page.goto(`${daemon.url}/#/system/files`);
    await page.getByRole("link", { name: "lights" }).click();
    await page.getByRole("link", { name: /M 31\// }).click();
    const preview = page.waitForResponse((r) => r.url().includes("/preview?"));
    await page.getByRole("link", { name: /Light_/ }).click();
    expect((await preview).status()).toBe(200);
    await expect(page.getByRole("button", { name: "Download" })).toBeInViewport();
    await page.reload();
    const download = page.waitForEvent("download");
    await page.getByRole("button", { name: "Download" }).click();
    expect((await download).suggestedFilename()).toMatch(/\.fits$/);
    await expect(page.getByRole("application", { name: /Light_/ })).toBeVisible();
    await shot(page, "files");
    expect(await overflow(page)).toEqual([]);
    await page.getByRole("link", { name: /notes\.txt/ }).click();
    await expect(page.getByText("No preview for this file.")).toBeVisible();
  });

  test("the password is changed and a token is revoked only after asking", async ({ page }) => {
    await daemon.api("POST", "/system/tokens", { name: LONG.slice(0, 40), scope: "read" });
    await page.goto(`${daemon.url}/#/system/access`);
    await page.locator('input[name="new-password"]').fill("stern klar");
    await page.locator('input[name="repeat-password"]').fill("stern klar");
    await page.getByRole("button", { name: "Save password" }).click();
    await expect(page.getByText("The new password applies from now on.")).toBeVisible();
    await shot(page, "access");
    const revoke = page.getByRole("button", { name: `Revoke ${LONG.slice(0, 40)}` });
    await revoke.click();
    await page.getByRole("dialog").getByRole("button", { name: "Cancel" }).click();
    await expect(revoke).toBeVisible();
    await revoke.click();
    await page.getByRole("dialog").getByRole("button", { name: "Revoke" }).click();
    await expect(revoke).toHaveCount(0);
    await page.getByRole("button", { name: "Revoke admin" }).click();
    await page.getByRole("dialog").getByRole("button", { name: "Revoke" }).click();
    await expect(page.getByText(/only admin token/)).toBeVisible();
    await expect(page.getByRole("button", { name: "Revoke admin" })).toBeVisible();
  });

  test("MCP is switched here and the web interface asks before it goes away", async ({ page }) => {
    await page.goto(`${daemon.url}/#/system/access`);
    const mcp = page.getByRole("switch", { name: "AI programs may connect" });
    const before = await mcp.getAttribute("aria-checked");
    const after = before === "true" ? "false" : "true";
    await mcp.click();
    await expect(mcp).toHaveAttribute("aria-checked", after);
    expect((await daemon.api<{ enabled: boolean }>("GET", "/system/mcp")).enabled).toBe(after === "true");
    const web = page.getByRole("switch", { name: "Available in the browser" });
    await expect(web).toHaveAttribute("aria-checked", "true");
    await web.click();
    await expect(page.getByRole("dialog")).toContainText("loses its connection");
    await page.getByRole("dialog").getByRole("button", { name: "Cancel" }).click();
    await expect(web).toHaveAttribute("aria-checked", "true");
    await shot(page, "servers");
  });

  test("what the daemon copy lacks is explained", async ({ page }) => {
    test.skip(await has(daemon, "/notifications/channels"), "this ferroskyd has every route");
    await page.goto(`${daemon.url}/#/system/notifications`);
    await expect(page.getByText("Not available on this daemon")).toBeVisible();
    await page.goto(`${daemon.url}/#/system/plugins`);
    await expect(page.getByText("No plugin support")).toBeVisible();
    await page.goto(`${daemon.url}/#/system/safety`);
    await page.getByRole("button", { name: "Secure now" }).click();
    await page.getByRole("dialog").getByRole("button", { name: "Secure now" }).click();
    await expect(page.getByText("cannot secure the observatory yet")).toBeVisible();
    await page.goto(`${daemon.url}/#/system/site`);
    await page.getByRole("button", { name: "Take time from this device" }).click();
    await expect(page.getByText("cannot take the time yet")).toBeVisible();
  });

  test("secure against the daemon", async ({ page }) => {
    test.skip(!(await has(daemon, "/observatory/secure")), "this ferroskyd cannot secure");
    await page.goto(`${daemon.url}/#/system/safety`);
    await page.getByRole("button", { name: "Secure now" }).click();
    await page.getByRole("dialog").getByRole("button", { name: "Secure now" }).click();
    await expect(page.getByText("The observatory is secured")).toBeVisible({ timeout: 30_000 });
  });

  test("open the observatory, let the dome follow, then secure it", async ({ page }) => {
    test.skip(!(await has(daemon, "/observatory/open")), "this ferroskyd cannot open the observatory");
    for (const kind of ["safety-monitor", "mount", "dome", "flat-device"]) await daemon.api("PUT", `/devices/${kind}/connection`, {});
    await page.goto(`${daemon.url}/#/system/safety`);
    const open = page.getByRole("button", { name: "Open now" });
    await expect(page.getByRole("switch", { name: "Dome follows the mount" })).toBeChecked({ timeout: 30_000 });
    await open.click();
    await expect(page.getByRole("dialog")).toContainText("exposed to the weather");
    await page.getByRole("dialog").getByRole("button", { name: "Open now" }).click();
    await expect(page.getByText("The observatory is open")).toBeVisible({ timeout: 60_000 });
    await page.goto(`${daemon.url}/#/equipment`);
    await expect(page.getByRole("switch", { name: "Dome follows the mount" })).toBeChecked();
    await page.goto(`${daemon.url}/#/system/safety`);
    await page.getByRole("button", { name: "Secure now" }).click();
    await page.getByRole("dialog").getByRole("button", { name: "Secure now" }).click();
    await expect(page.getByText("The observatory is secured")).toBeVisible({ timeout: 60_000 });
    await page.goto(`${daemon.url}/#/equipment`);
    await expect(page.getByRole("switch", { name: "Dome follows the mount" })).not.toBeChecked();
  });

  test("fake routes: secure asks first and reports each step", async ({ page }) => {
    const writes = await fakeRoutes(page);
    await page.setViewportSize(SIZES[0]!);
    await page.goto(`${daemon.url}/#/system/safety`);
    const secure = page.getByRole("button", { name: "Secure now" });
    await expect(secure).toBeInViewport();
    await page.setViewportSize(SIZES[1]!);
    await page.reload();
    await expect(secure).toBeInViewport();
    await page.setViewportSize(SIZES[0]!);
    await page.getByRole("switch", { name: "Also warm up the camera" }).click();
    await secure.click();
    await expect(page.getByRole("dialog")).toContainText("the camera warms up");
    await shot(page, "safety-confirm");
    await page.getByRole("dialog").getByRole("button", { name: "Cancel" }).click();
    expect(writes).toEqual([]);
    await secure.click();
    await page.getByRole("dialog").getByRole("button", { name: "Secure now" }).click();
    await expect(page.getByText("Securing did not fully succeed")).toBeVisible();
    await expect(page.getByText("the shutter does not report closed")).toBeVisible();
    expect(writes[0]?.body).toEqual({ warmCamera: true });
    await shot(page, "safety-result");
    expect(await overflow(page)).toEqual([]);
    expect(await violations(page)).toEqual([]);
  });

  test("fake routes: an email channel and the settings of the night reports", async ({ page }) => {
    const writes = await fakeRoutes(page);
    await page.setViewportSize(SIZES[0]!);
    await prefer(page, "locale", "de");
    await page.goto(`${daemon.url}/#/system/notifications`);
    await page.getByRole("radio", { name: "Deutsch" }).click();
    await expect.poll(() => writes.at(-1)?.body).toEqual({ language: "de", savePage: true, attachPage: true });
    await page.getByRole("switch", { name: /^Jeden Bericht/ }).click();
    await expect.poll(() => writes.at(-1)?.body).toEqual({ language: "de", savePage: false, attachPage: true });

    await page.getByText("Kanal hinzufügen").click();
    await page.getByRole("button", { name: /^Dienst/ }).click();
    await page.getByRole("option", { name: "E-Mail" }).click();
    const field = (name: string) => page.getByRole("textbox", { name });
    await page.getByRole("textbox", { name: "Name", exact: true }).fill("Post");
    await field("Mailserver (SMTP)").fill("smtp.example.org");
    await page.getByRole("radio", { name: "STARTTLS" }).click();
    await field("Port (optional)").fill("587");
    await field("Benutzername (optional)").fill("ich");
    await page.getByLabel("Passwort (optional)").fill("geheim");
    await field("Empfänger").fill("a@example.org, b@example.org");
    await expect(page.getByText("Der Benutzername ist keine E-Mail-Adresse", { exact: false })).toBeVisible();
    await shot(page, "notifications-email");
    expect(await violations(page)).toEqual([]);
    expect(await overflow(page)).toEqual([]);
    await field("Absender (Standard: der Benutzername)").fill("ich@example.org");
    await page.getByRole("button", { name: "Kanal speichern" }).click();
    await expect(page.getByText("Kanal angelegt.")).toBeVisible();
    expect(writes.at(-1)?.body).toEqual({
      name: "Post",
      settings: {
        kind: "email", server: "smtp.example.org", security: "startTls", port: 587, username: "ich",
        password: "geheim", from: "ich@example.org", to: ["a@example.org", "b@example.org"],
      },
    });
  });

  test("fake routes: an update is confirmed, followed over the restart and reported", async ({ page }) => {
    const id = "0190a000-0000-7000-8000-00000000000a";
    const job = (state: string, message: string, fraction: number) => ({
      id, kind: "update.install", state, createdAt: "2027-01-05T18:00:00Z", progress: { message, fraction }, resources: [],
    });
    let state: Record<string, unknown> = UPDATE;
    let running: Record<string, unknown> | null = job("running", "downloading", 0.42);
    await fakeRoutes(page);
    await page.route(/\/api\/v1\/system\/update$/, (route) => route.fulfill({ json: state }));
    await page.route(/\/api\/v1\/jobs\?.*update/, (route) => route.fulfill({ json: { items: [], nextCursor: null } }));
    await page.route(`**/api/v1/jobs/${id}`, (route) =>
      running
        ? route.fulfill({ json: running })
        : route.fulfill({ status: 404, contentType: "application/problem+json", json: { type: "about:blank", title: "Not found", status: 404, code: "job-not-found" } }),
    );
    const posted: unknown[] = [];
    await page.route(/\/api\/v1\/system\/update\/install$/, (route) => {
      posted.push(route.request().postDataJSON());
      return route.fulfill({ status: 202, json: running });
    });

    // The note on the start page waits and can be put away for this version.
    await page.goto(`${daemon.url}/#/`);
    await expect(page.getByText("Ferrosky 0.4.0 is available.")).toBeVisible();
    await page.getByRole("link", { name: "Show what is new" }).click();

    await expect(page.getByText("Lucky imaging for planets, see the guide.")).toBeVisible();
    await expect(page.getByText("<img src=x> stays text")).toBeVisible();
    await page.getByRole("button", { name: "Install 0.4.0" }).click();
    await page.getByRole("dialog").getByRole("button", { name: "Install 0.4.0" }).click();
    await expect(page.getByRole("progressbar", { name: "Downloading and checking" })).toBeVisible();
    expect(posted).toEqual([{ version: "0.4.0" }]);
    await shot(page, "update-running");

    // The daemon comes back as the new version and no longer knows the job.
    running = null;
    state = {
      ...UPDATE,
      installedVersion: "0.4.0",
      available: undefined,
      last: { outcome: "installed", version: "0.4.0", from: "0.3.0", at: "2027-01-05T18:05:00Z" },
    };
    await page.reload();
    await expect(page.getByText("Updated from 0.3.0 to 0.4.0")).toBeVisible();
    await expect(page.getByRole("button", { name: "Install 0.4.0" })).toHaveCount(0);
    await page.goto(`${daemon.url}/#/`);
    await expect(page.getByRole("heading", { name: "Equipment" })).toBeVisible();
    await expect(page.getByText("is available")).toHaveCount(0);
  });

  test("fake routes: time, position with a far move, channels and plugins", async ({ page, context }) => {
    const writes = await fakeRoutes(page);
    await context.grantPermissions(["geolocation"]);
    await context.setGeolocation({ latitude: 50.1, longitude: 8.6 });
    await page.goto(`${daemon.url}/#/system/site`);
    await page.getByRole("button", { name: "Take time from this device" }).click();
    await expect(page.getByText("Ferrosky clock corrected by 4.2 s.")).toBeVisible();
    await page.getByRole("button", { name: "Take position from this device" }).click();
    await expect(page.getByRole("dialog")).toContainText("342.0 km");
    await page.getByRole("dialog").getByRole("button", { name: "Use the new site" }).click();
    await expect(page.getByText("342.0 km from the old one")).toBeVisible();
    expect(writes.at(-1)?.body).toMatchObject({ source: "device", latitudeDeg: 50.1, confirm: true });

    await page.goto(`${daemon.url}/#/system/notifications`);
    await page.getByRole("button", { name: "Send test" }).click();
    await expect(page.getByText(/test message reached/)).toBeVisible();
    await page.getByRole("switch", { name: "Send messages to this channel" }).click();
    await expect(page.getByRole("switch", { name: "Send messages to this channel" })).not.toBeChecked();
    // Secrets go back as "keep", with the version that was read.
    expect(writes.at(-1)).toMatchObject({ method: "PUT", match: '"e1"', body: { settings: { token: { set: true } } } });
    await page.getByText("Add channel").click();
    await page.getByRole("textbox", { name: "Name", exact: true }).fill("Handy");
    await page.getByRole("textbox", { name: "Topic" }).fill("nacht");
    await page.getByLabel("Access token (optional)").fill("geheim");
    await expect(page.getByLabel("Access token (optional)")).toHaveAttribute("type", "password");
    await shot(page, "notifications");
    expect(await violations(page)).toEqual([]);
    await page.getByRole("button", { name: "Save channel" }).click();
    await expect(page.getByText("Channel added.")).toBeVisible();
    expect(writes.at(-1)?.body).toEqual({ name: "Handy", settings: { kind: "ntfy", topic: "nacht", token: "geheim" } });
    await page.getByRole("button", { name: "Delete" }).click();
    await page.getByRole("dialog").getByRole("button", { name: "Delete" }).click();
    await expect(page.getByText("No channel yet")).toBeVisible();

    const uploads: string[] = [];
    for (const path of ["/plugins/install", "/plugins/star-counter/update"]) {
      await page.route(`**/api/v1${path}`, (route) => {
        uploads.push(path);
        expect(route.request().headers()["content-type"]).toContain("multipart/form-data");
        return path === "/plugins/install"
          ? json(route, { status: 409, title: "x", code: "x", reason: "plugin-already-installed", reasonArgs: { plugin: "star-counter" } }, 409)
          : json(route, { id: "j", kind: "plugin.update", state: "succeeded", progress: {}, resources: [] }, 202);
      });
    }
    await page.goto(`${daemon.url}/#/system/plugins`);
    await page.getByRole("button", { name: /^Start: / }).click();
    await page.getByRole("button", { name: /^Turn off: Stern/ }).click();
    await expect(page.getByRole("button", { name: /^Start: / })).toBeVisible();
    await expect(page.getByText("Version 1.3.0 is available.")).toBeVisible();
    await expect(page.getByRole("button", { name: "Install version 1.3.0: sky-quality" })).toBeVisible();
    await page.getByText("Details").click();
    await expect(page.getByText("control these devices: camera, filter wheel")).toBeVisible();
    expect(await violations(page)).toEqual([]);
    expect(await overflow(page)).toEqual([]);
    await shot(page, "plugins");

    // A file of an installed plugin becomes an update.
    const file = (name: string) => ({ name, mimeType: "application/octet-stream", buffer: Buffer.from("x") });
    const chooser = page.waitForEvent("filechooser");
    await page.getByRole("button", { name: "Choose package and signature" }).click();
    await (await chooser).setFiles([file("s-1.3.0.zip"), file("s-1.3.0.zip.minisig")]);
    await page.getByRole("button", { name: "Install", exact: true }).click();
    await expect(page.getByText("Installed.", { exact: true })).toBeVisible();
    expect(uploads).toEqual(["/plugins/install", "/plugins/star-counter/update"]);
  });

  for (const size of SIZES) {
    for (const theme of ["day", "dark", "night"]) {
      for (const locale of ["en", "de"]) {
        test(`${size.width}x${size.height} ${theme} ${locale}: axe and no overflow`, async ({ page }) => {
          await fakeRoutes(page);
          await page.setViewportSize(size);
          await prefer(page, "theme", theme);
          await prefer(page, "locale", locale);
          const failures: string[] = [];
          for (const part of ["", "safety", "jobs", "events", "site", "settings", "files/lights/M%2031", "notifications", "access", "plugins", "update", "diagnostics"]) {
            await page.goto(`${daemon.url}/#/system/${part}`);
            await expect(page.locator("main :is(section, ul, a)").first()).toBeVisible();
            await page.waitForLoadState("networkidle");
            await shot(page, `${part.split("/")[0] || "overview"}-${theme}-${locale}`);
            failures.push(...(await overflow(page)).map((f) => `${part}: overflow ${f}`));
            failures.push(...(await violations(page)).map((f) => `${part}: ${f}`));
          }
          expect(failures).toEqual([]);
        });
      }
    }
  }
});

test.describe("system with smaller scopes", () => {
  let daemon: Daemon;
  test.beforeAll(async () => (daemon = await startDaemon({ login: true })));
  test.afterAll(async () => daemon?.stop());

  // Refused buttons are pressed by key: a forced click would hit whatever covers them.
  for (const scope of ["read", "control"] as const) {
    test(`a ${scope} token sees what it may not do`, async ({ page }) => {
      const writes = await fakeRoutes(page);
      const token = await tokenOf(daemon, scope);
      await page.setViewportSize(SIZES[0]!);
      await signIn(page, daemon, token);

      await page.goto(`${daemon.url}/#/system/access`);
      await expect(page.getByText("Only for administrators")).toBeVisible();
      await shot(page, `access-${scope}`);
      await page.goto(`${daemon.url}/#/system/settings`);
      await expect(page.getByText("Changing settings needs the admin scope.")).toBeVisible();
      await expect(page.getByRole("textbox", { name: "Latitude" })).toBeDisabled();
      await page.goto(`${daemon.url}/#/system/site`);
      // Both cards load first: a late one would move the button from under the pointer.
      await expect(page.getByText("Time zone")).toBeVisible();
      await expect(page.getByText("Backyard")).toBeVisible();
      await page.getByRole("button", { name: "Take time from this device" }).press("Enter");
      await expect(page.locator(".bubble").filter({ hasText: "admin scope" })).toBeVisible();
      await page.goto(`${daemon.url}/#/system/notifications`);
      await expect(page.getByText("Adding, changing and deleting")).toBeVisible();
      await page.getByRole("button", { name: "Delete" }).press("Enter");
      await expect(page.getByRole("dialog")).toHaveCount(0);

      await page.goto(`${daemon.url}/#/system/safety`);
      await page.getByRole("button", { name: "Secure now" }).press("Enter");
      if (scope === "read") {
        await expect(page.locator(".bubble").filter({ hasText: "needs more rights" })).toBeVisible();
        await expect(page.getByRole("dialog")).toHaveCount(0);
      } else {
        await expect(page.getByRole("dialog")).toBeVisible();
        await page.getByRole("dialog").getByRole("button", { name: "Cancel" }).click();
      }
      expect(writes).toEqual([]);
      expect(await violations(page)).toEqual([]);
    });
  }
});
