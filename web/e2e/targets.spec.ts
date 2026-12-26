// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { crc32, deflateSync } from "node:zlib";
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
const CATALOG = fileURLToPath(new URL("../../assets/catalog", import.meta.url)).replaceAll("\\", "/");
const PICTURES = mkdtempSync(join(tmpdir(), "ferrosky-pictures-"));
const CONFIG = {
  top: [`catalog_dir = ${JSON.stringify(CATALOG)}`],
  tables: ["[files.roots]", `pictures = ${JSON.stringify(PICTURES.replaceAll("\\", "/"))}`, "[sim.mount]", "slewRateDegS = 3.0", "[platesolve]", "simulator = true"],
};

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
    [...document.querySelectorAll("html, main, main section, main details, main .targets")]
      .filter((e) => e.scrollWidth > e.clientWidth + 1)
      .map((e) => `${e.tagName}.${e.className}`),
  );

const prefer = (page: Page, key: string, value: string) =>
  page.addInitScript(([k, v]) => localStorage.setItem(k!, v!), [`ferrosky.${key}`, value]);

/** A grey 512 pixel tile, so no test depends on the survey server. */
function tile(): Buffer {
  const chunk = (type: string, data: Buffer) => {
    const body = Buffer.concat([Buffer.from(type), data]);
    const out = Buffer.alloc(body.length + 8);
    out.writeUInt32BE(data.length, 0);
    body.copy(out, 4);
    out.writeUInt32BE(crc32(body), body.length + 4);
    return out;
  };
  const header = Buffer.alloc(13);
  header.writeUInt32BE(512, 0);
  header.writeUInt32BE(512, 4);
  header[8] = 8; // bit depth, greyscale
  const rows = Buffer.alloc(513 * 512);
  for (let y = 0; y < 512; y++) for (let x = 0; x < 512; x++) rows[y * 513 + 1 + x] = (x ^ y) & 0x7f;
  return Buffer.concat([
    Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]),
    chunk("IHDR", header),
    chunk("IDAT", deflateSync(rows)),
    chunk("IEND", Buffer.alloc(0)),
  ]);
}

const tiles = (page: Page) =>
  page.route("**/surveys/*/tiles/**", (route) => route.fulfill({ contentType: "image/png", body: tile() }));

/** A small picture with a few stars. */
function fits(cards: Record<string, string>): Buffer {
  const all = { SIMPLE: "T", BITPIX: "-32", NAXIS: "2", NAXIS1: "64", NAXIS2: "48", ...cards };
  const lines = Object.entries(all).map(([k, v]) => `${k.padEnd(8)}= ${v.padStart(20)}`.padEnd(80));
  const header = [...lines, "END".padEnd(80)].join("");
  const data = Buffer.alloc(Math.ceil((64 * 48 * 4) / 2880) * 2880);
  for (let i = 0; i < 64 * 48; i++) data.writeFloatBE(i % 517 === 0 ? 0.9 : 0.01, i * 4);
  return Buffer.concat([Buffer.from(header.padEnd(Math.ceil(header.length / 2880) * 2880)), data]);
}

const WCS = {
  OBJECT: "'M 81    '",
  CTYPE1: "'RA---TAN'",
  CTYPE2: "'DEC--TAN'",
  CRVAL1: "148.888",
  CRVAL2: "69.065",
  CRPIX1: "32.5",
  CRPIX2: "24.5",
  // Turned by 30 degrees.
  CD1_1: "-0.0173205",
  CD1_2: "0.01",
  CD2_1: "0.01",
  CD2_2: "0.0173205",
  ROWORDER: "'TOP-DOWN'",
};

const survey = async (page: Page, name: string) => {
  await page.getByRole("button", { name: /^(Sky survey|Himmelsaufnahme) / }).click();
  await page.getByRole("option", { name }).click();
};

const search = (page: Page) => page.getByRole("searchbox", { name: /catalogue number/ });
const slew = (page: Page) => page.getByRole("button", { name: "Slew", exact: true });
const center = (page: Page) => page.getByRole("button", { name: "Slew and center" });
const motion = (page: Page) => page.getByTestId("motion");
const mountJobs = (daemon: Daemon) =>
  daemon
    .api<{ items: { resources: string[] }[] }>("GET", "/jobs?state=running")
    .then((p) => p.items.filter((j) => j.resources.includes("mount")).length);

test.describe("targets", () => {
  let daemon: Daemon;
  test.beforeAll(async () => {
    daemon = await startDaemon({ config: CONFIG });
    await daemon.api("PUT", "/devices/camera/connection", {});
    await daemon.api("PUT", "/devices/mount/connection", {});
    await expect.poll(async () => (await daemon.api<{ connected: boolean }>("GET", "/devices/mount")).connected).toBe(true);
    const state = await daemon.api<{ status: { atPark: boolean } }>("GET", "/devices/mount");
    if (state.status.atPark) await daemon.api("POST", "/devices/mount/unpark");
  });
  test.afterAll(async () => {
    await daemon?.stop();
    rmSync(PICTURES, { recursive: true, force: true });
  });

  test("the framing of an old picture is taken over", async ({ page }) => {
    writeFileSync(join(PICTURES, "old.fits"), fits(WCS));
    writeFileSync(join(PICTURES, "notes.txt"), "no picture");
    await page.setViewportSize(SIZES[0]!);
    await tiles(page);
    await page.goto(`${daemon.url}/#/targets`);
    await page.getByRole("button", { name: "Picture on the Ferrosky computer" }).click();
    const files = page.getByRole("list", { name: "Picture on the Ferrosky computer" });
    const folder = files.getByRole("button", { name: "pictures/" });
    if ((await daemon.api<{ roots: string[] }>("GET", "/files")).roots.length > 1) await folder.click();
    await expect(files.getByRole("button", { name: /old\.fits/ })).toBeVisible();
    await expect(files.getByText("notes.txt")).toHaveCount(0);
    await files.getByRole("button", { name: /old\.fits/ }).scrollIntoViewIfNeeded();
    await shot(page, "file-list");
    await files.getByRole("button", { name: /old\.fits/ }).click();

    await expect(page.getByRole("heading", { name: "M 81" })).toBeVisible();
    await expect(page.getByText("the picture had its position")).toBeVisible();
    await expect(page.getByText(/The picture shows 1\.28° × 0\.96°, your camera/)).toBeVisible();
    const angle = page.getByRole("textbox", { name: "Camera angle" });
    await expect(angle).toHaveValue("30");
    const camera = page.locator("main svg rect.camera");
    const old = page.locator("main svg rect.old");
    await expect(camera).toHaveAttribute("transform", /rotate\(-30 /);
    await page.getByText(/The picture shows/).scrollIntoViewIfNeeded();
    await shot(page, "file-text");
    await camera.scrollIntoViewIfNeeded();
    await shot(page, "file-framing");
    expect(await overflow(page)).toEqual([]);
    expect(await violations(page)).toEqual([]);
    await page.setViewportSize({ width: 1900, height: 1000 });
    await page.getByText(/The picture shows/).scrollIntoViewIfNeeded();
    await shot(page, "file-framing");
    await page.setViewportSize(SIZES[0]!);
    // The camera can be turned to match; the outline of the picture stays.
    await angle.fill("90");
    await angle.press("Enter");
    await expect(camera).toHaveAttribute("transform", /rotate\(-90 /);
    await expect(old).toHaveAttribute("transform", /rotate\(-30/);

    // Saving keeps the angle of the camera.
    await page.getByRole("button", { name: "Save target" }).click();
    await expect(page.getByRole("button", { name: "Remove target" })).toBeVisible();
    await expect(angle).toHaveValue("90");
    await page.getByRole("button", { name: "Remove target" }).click();
    await page.getByRole("dialog").getByRole("button", { name: "Remove target" }).click();
    await expect(page.getByRole("button", { name: "Save target" })).toBeVisible();

    // Another target ends the framing.
    await page.goto(`${daemon.url}/#/targets?ra=180&dec=85&name=Pole`);
    await expect(old).toHaveCount(0);
  });

  test("a picture of this device is solved, and a wrong file says so", async ({ page }) => {
    await tiles(page);
    await page.goto(`${daemon.url}/#/targets`);
    const input = page.locator('input[type="file"][accept*="xisf"]');
    await input.setInputFiles({ name: "wrong.fits", mimeType: "application/octet-stream", buffer: Buffer.from("text") });
    await expect(page.getByRole("alert").filter({ hasText: "This is not a FITS or XISF picture." }).first()).toBeVisible();
    await shot(page, "file-wrong");
    await input.setInputFiles({ name: "Veil east.fits", mimeType: "application/octet-stream", buffer: fits({}) });
    await expect(page.getByRole("heading", { name: "Veil east" })).toBeVisible({ timeout: 60_000 });
    await expect(page.getByText("plate solving found the position")).toBeVisible();
  });

  test("another survey shows its credit, and gives way when it fails", async ({ page }) => {
    await tiles(page);
    await page.route("**/surveys/sdss9-color/tiles/**", (route) =>
      route.fulfill({ status: 404, contentType: "application/problem+json", json: { status: 404, reason: "survey-empty" } }),
    );
    await page.route("**/surveys/nsns-halpha/tiles/**", (route) =>
      route.fulfill({ status: 503, contentType: "application/problem+json", json: { status: 503, reason: "survey-image" } }),
    );
    await page.goto(`${daemon.url}/#/targets?ra=180&dec=85&name=Pole`);
    await page.getByText("Framing preview").click();
    await page.getByRole("button", { name: "Show preview" }).click();
    await expect(page.getByText("STScI, NASA, CDS")).toBeVisible();
    await survey(page, "2MASS Color (infrared)");
    await expect(page.getByText("IPAC/Caltech")).toBeVisible();
    await expect(page.getByRole("link", { name: "Public domain" })).toHaveAttribute("href", /^https:\/\/irsa/);
    await survey(page, "SDSS9 Color");
    await expect(page.getByText("SDSS9 Color has no pictures of this place.")).toBeVisible();
    await shot(page, "survey-empty", true);
    await survey(page, "NSNS H-alpha");
    await expect(page.getByText("NSNS H-alpha does not answer. You see DSS2 Color.")).toBeVisible();
    await shot(page, "survey-down", true);
    // The choice stays for the next visit.
    await page.reload();
    await page.getByText("Framing preview").click();
    await expect(page.getByRole("button", { name: /^Sky survey / })).toContainText("NSNS H-alpha");
  });

  test("the surface brightness limits the galaxies", async ({ page }) => {
    await page.goto(`${daemon.url}/#/targets`);
    const results = page.getByRole("list", { name: "Search results" });
    await search(page).fill("M 101");
    await expect(results.getByRole("button", { name: /^M101\b/ })).toBeVisible();
    await page.getByText("Filters", { exact: true }).click();
    const limit = page.getByRole("textbox", { name: "Surface brightness at most" });
    await limit.fill("20");
    await limit.press("Enter");
    await expect(results.getByRole("button", { name: /^M101\b/ })).toHaveCount(0);
    await limit.fill("26");
    await limit.press("Enter");
    await expect(results.getByRole("button", { name: /^M101 .*mag\/arcsec²/ })).toBeVisible();
    await shot(page, "surface");
  });

  test("search, look, centre, solve, frame, save and remove", async ({ page }) => {
    await page.setViewportSize(SIZES[0]!);
    await tiles(page);
    await page.goto(`${daemon.url}/#/targets`);
    await expect(search(page)).toBeInViewport();
    await search(page).fill("M 81");
    await page.getByRole("list", { name: "Search results" }).getByRole("button", { name: /^M81,/ }).click();
    await expect(page.getByTestId("seen")).toContainText("Above the horizon");
    await expect(center(page)).toBeInViewport();
    await expect(page.getByRole("img", { name: /Altitude of/ })).toBeVisible();
    await shot(page, "detail");

    await center(page).click();
    await expect(page.getByRole("dialog")).toContainText("The mount moves now");
    await page.getByRole("dialog").getByRole("button", { name: "Slew and center" }).click();
    await expect(motion(page)).toContainText("Centering: ");
    await expect(motion(page)).toContainText(/Centered, .* off/, { timeout: 60_000 });
    await shot(page, "centered");

    await daemon.api("POST", "/imaging/captures", { exposureS: 0.1, type: "light" });
    const solve = page.getByRole("button", { name: "Solve latest image" });
    await expect(solve).not.toHaveAttribute("aria-disabled", "true");
    await solve.click();
    await expect(page.getByTestId("solution")).toContainText("Away from the target", { timeout: 30_000 });
    await page.getByRole("button", { name: "Sync mount" }).click();
    await page.getByRole("dialog").getByRole("button", { name: "Sync mount" }).click();
    await expect(page.getByText("Mount synced.")).toBeVisible();

    await page.getByText("Framing preview").click();
    await page.getByRole("button", { name: "Show preview" }).click();
    await expect(page.getByText("North up, east left.")).toBeVisible();
    await expect(page.locator("main svg rect[transform]")).toBeVisible();
    await page.getByRole("textbox", { name: "Camera angle" }).fill("30");
    await page.getByRole("textbox", { name: "Camera angle" }).press("Enter");
    await expect(page.locator("main svg rect[transform]")).toHaveAttribute("transform", /rotate\(-30 /);
    await page.getByText("North up, east left.").scrollIntoViewIfNeeded();
    await shot(page, "framing");

    await page.getByRole("button", { name: "Save target" }).click();
    await expect(page.getByRole("button", { name: "Remove target" })).toBeVisible();
    await page.reload();
    await expect(page.getByRole("button", { name: "Remove target" })).toBeVisible();
    await page.getByRole("button", { name: "Use for capture" }).click();
    await expect(page).toHaveURL(/#\/capture/);
    const settings = await page.evaluate(() => localStorage.getItem("ferrosky.capture"));
    expect(settings).toContain("Bode");
    await page.goBack();
    await page.getByRole("button", { name: "Remove target" }).click();
    await page.getByRole("dialog").getByRole("button", { name: "Remove target" }).click();
    await expect(page.getByRole("button", { name: "Save target" })).toBeVisible();
    await page.getByRole("button", { name: "Back to the list" }).click();
    await expect(page.getByText("No saved targets")).toBeVisible();
  });

  test("a reload finds the running slew and it can be cancelled", async ({ page }) => {
    // Start far away, so the slew takes a while.
    await daemon.api("POST", "/devices/mount/slew", { target: { raDeg: 0, decDeg: 30 } });
    await expect.poll(() => mountJobs(daemon), { timeout: 90_000 }).toBe(0);
    await page.goto(`${daemon.url}/#/targets?ra=180&dec=80&name=Far`);
    await slew(page).click();
    await page.getByRole("dialog").getByRole("button", { name: "Slew", exact: true }).click();
    await expect(motion(page)).toContainText("Slewing: Far");
    await expect(center(page)).toHaveAttribute("aria-disabled", "true");
    await page.reload();
    await expect(motion(page)).toContainText("Slewing: started elsewhere");
    await shot(page, "slewing");
    await page.getByRole("button", { name: "Cancel motion" }).click();
    await expect(motion(page)).toContainText("Motion stopped.");
    await expect.poll(() => mountJobs(daemon)).toBe(0);
  });

  test("below the horizon and a running sequence refuse with a reason", async ({ page }) => {
    await page.goto(`${daemon.url}/#/targets`);
    await page.getByText("Enter coordinates").click();
    await page.getByRole("textbox", { name: "Right ascension (J2000)" }).fill("5 60");
    await page.getByRole("textbox", { name: "Declination (J2000)" }).fill("-80");
    await page.getByRole("button", { name: "Show target" }).click();
    await expect(page.getByText("Enter hours from 0 to 24")).toBeVisible();
    await page.getByRole("textbox", { name: "Right ascension (J2000)" }).fill("05 00 00");
    await page.getByRole("button", { name: "Show target" }).click();
    await expect(page.getByTestId("seen")).toContainText("Below the horizon");
    await expect(slew(page)).toHaveAttribute("aria-disabled", "true");
    await expect(page.getByText("The target is below the horizon.").first()).toBeVisible();
    await shot(page, "below");
    await slew(page).click({ force: true });
    await expect(page.getByRole("dialog")).toHaveCount(0);

    await page.route("**/sequencer/state", async (route) => {
      const response = await route.fetch();
      await route.fulfill({ response, json: { ...(await response.json()), status: "running" } });
    });
    await page.goto(`${daemon.url}/#/targets?ra=180&dec=85&name=Pole`);
    await page.reload();
    await expect(page.getByText("A sequence is running and uses the mount.").last()).toBeVisible();
    await expect(slew(page)).toHaveAttribute("aria-disabled", "true");
  });

  test("only what stands well tonight, and a position without an object has its night too", async ({ page }) => {
    await page.goto(`${daemon.url}/#/targets`);
    const results = page.getByRole("list", { name: "Search results" });
    // 47 Tucanae never rises at the example site.
    await search(page).fill("NGC 104");
    await expect(results.getByRole("button", { name: /^NGC ?0?104\b/ }).first()).toBeVisible();
    await page.getByText("Filters", { exact: true }).click();
    await page.getByRole("switch", { name: "Only well visible tonight" }).click();
    await expect(results.getByRole("button", { name: /^NGC ?0?104\b/ })).toHaveCount(0);
    await search(page).fill("M 81");
    await expect(results.getByRole("button", { name: /^M81,/ })).toBeVisible();
    await shot(page, "tonight");

    const forecast = page.waitForResponse((response) => response.url().includes("/sky/visibility"));
    await page.goto(`${daemon.url}/#/targets?ra=180&dec=80&name=Empty`);
    expect((await forecast).ok()).toBe(true);
    await expect(page.getByRole("img", { name: /Altitude of/ })).toBeVisible();
  });

  test("the planetarium's object is taken over", async ({ page }) => {
    // The daemon binary of the tests may predate the route, so it is stood in for.
    await page.route("**/system/capabilities", async (route) => {
      const response = await route.fetch();
      await route.fulfill({ response, json: { ...(await response.json()), planetariumSources: ["stellarium"] } });
    });
    await page.route("**/profiles/active", async (route) => {
      const response = await route.fetch();
      const profile = await response.json();
      profile.settings.planetarium = { preferred: "stellarium" };
      await route.fulfill({ response, json: profile });
    });
    await page.route("**/planetarium/target", (route) =>
      route.fulfill({ json: { source: "stellarium", name: "Vega", canGetRotation: false, coordinates: { raDeg: 279.23, decDeg: 38.78 } } }),
    );
    await page.goto(`${daemon.url}/#/targets`);
    await page.getByRole("button", { name: "Take the object from Stellarium" }).click();
    await expect(page.getByRole("heading", { name: "Vega" })).toBeVisible();
  });

  for (const size of SIZES) {
    for (const theme of ["dark", "night"]) {
      for (const locale of ["en", "de"]) {
        test(`${size.width}x${size.height} ${theme} ${locale}: axe and no overflow`, async ({ page }) => {
          await page.setViewportSize(size);
          await tiles(page);
          await prefer(page, "theme", theme);
          await prefer(page, "locale", locale);
          await page.goto(`${daemon.url}/#/targets`);
          await page.getByRole("searchbox").fill("ngc 70");
          await expect(page.getByRole("list", { name: /results|Suchergebnisse/ })).toBeVisible();
          await expect(page.locator("main .stats").first()).toBeVisible();
          await shot(page, `list-${theme}-${locale}`);
          expect(await overflow(page)).toEqual([]);
          expect(await violations(page)).toEqual([]);
          await page.goto(
            `${daemon.url}/#/targets?ra=180&dec=85&name=${encodeURIComponent("Nordamerikanebel und Pelikannebel Mosaik mit sehr langem Namen 12")}`,
          );
          await expect(page.locator("main figure svg[role=img]")).toBeVisible();
          await page.waitForLoadState("networkidle");
          await shot(page, `pick-${theme}-${locale}`);
          for (const summary of await page.locator("main .side summary").all()) await summary.click();
          await page.getByRole("button", { name: /Show preview|Vorschau anzeigen/ }).click();
          await expect(page.getByText(/North up|Norden oben/)).toBeVisible();
          await shot(page, `open-${theme}-${locale}`, true);
          expect(await overflow(page)).toEqual([]);
          expect(await violations(page)).toEqual([]);
        });
      }
    }
  }
});

test.describe("targets without a catalogue or permission", () => {
  let daemon: Daemon;
  test.beforeAll(async () => (daemon = await startDaemon({ login: true, noCatalog: true })));
  test.afterAll(async () => daemon?.stop());

  test("explains what to install and why nothing moves", async ({ page }) => {
    const { token } = await daemon.api<{ token: string }>("POST", "/system/tokens", { name: "reader", scope: "read" });
    await page.setViewportSize(SIZES[0]!);
    await page.goto(`${daemon.url}/#/targets`);
    await page.getByText("Advanced: access token").click();
    await page.locator('input[name="token"]').fill(token);
    await page.getByRole("button", { name: "Sign in with the token" }).click();
    await expect(page.getByRole("button", { name: "Sign in with the token" })).toHaveCount(0);
    await page.goto(`${daemon.url}/#/targets`);
    await expect(page.getByText("The star catalogue is missing")).toBeVisible();
    await shot(page, "no-catalogue");
    await page.goto(`${daemon.url}/#/targets?ra=180&dec=85&name=Pole`);
    await expect(slew(page)).toHaveAttribute("aria-disabled", "true");
    await expect(page.getByText("This needs the control scope").first()).toBeVisible();
    expect(await violations(page)).toEqual([]);
  });
});
