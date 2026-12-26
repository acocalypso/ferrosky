// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
import { randomUUID } from "node:crypto";
import { fileURLToPath } from "node:url";
import { crc32, deflateSync } from "node:zlib";
import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Page } from "@playwright/test";
import { startDaemon, type Daemon } from "./daemon";
import { settled } from "./settled";

const SIZES = [
  { width: 390, height: 844 },
  { width: 810, height: 550 },
  { width: 1900, height: 1000 },
];
const SHOTS = process.env.SHOTS;
const CATALOG = fileURLToPath(new URL("../../assets/catalog", import.meta.url)).replaceAll("\\", "/");
const CONFIG = { top: [`catalog_dir = ${JSON.stringify(CATALOG)}`], tables: ["[sim.mount]", "slewRateDegS = 3.0", "[platesolve]", "simulator = true"] };
/** A dark grey tile, so no test depends on the survey server. */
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
  const rows = Buffer.alloc(513 * 512, 24);
  for (let y = 0; y < 512; y++) rows[y * 513] = 0;
  const signature = Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]);
  return Buffer.concat([signature, chunk("IHDR", header), chunk("IDAT", deflateSync(rows)), chunk("IEND", Buffer.alloc(0))]);
}
const TILE = tile();

async function shot(page: Page, name: string) {
  const size = page.viewportSize();
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/atlas-${name}-${size?.width}x${size?.height}.png` });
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
    [...document.querySelectorAll("html, main, main section, main section > div, main details")]
      .filter((e) => e.scrollWidth > e.clientWidth + 1)
      .map((e) => `${e.tagName}.${e.className}`),
  );

const prefer = (page: Page, key: string, value: string) =>
  page.addInitScript(([k, v]) => localStorage.setItem(k!, v!), [`ferrosky.${key}`, value]);

const map = (page: Page) => page.getByTestId("atlas-map");
const tool = (page: Page, name: string) => page.getByRole("toolbar").getByRole("button", { name, exact: true });
const button = (page: Page, name: string) => page.locator("main section").getByRole("button", { name, exact: true });
const place = (page: Page) => page.getByTestId("atlas-frame").locator(".place");

async function open(page: Page, url: string) {
  await page.route("**/surveys/*/{tiles/**,allsky}", (route) => route.fulfill({ contentType: "image/png", body: TILE }));
  await page.goto(url);
  await expect(page.getByRole("toolbar")).toBeVisible({ timeout: 30_000 });
}

/** M 81 never sets at the site. */
async function choose(page: Page) {
  await tool(page, "Find an object").click();
  const search = page.getByRole("searchbox", { name: "Find an object" });
  await expect(search).toBeFocused();
  await search.fill("M 81");
  await page.getByRole("button", { name: /M81/ }).first().click();
  await expect(page.getByTestId("atlas-object")).toContainText("M81");
}

type Json = Record<string, unknown>;
const TARGET = randomUUID();
const sequence = (params: Json): Json => {
  const node = (kind: string, extra: Json = {}): Json => ({ id: randomUUID(), kind, ...extra });
  const items = [node("plateSolve.centerAndRotate", { params: { positionAngleDeg: 10 } })];
  const block = { id: TARGET, kind: "container.deepSkyObject", params, items };
  return {
    format: "ferrosky.sequence",
    version: 1,
    root: node("container.root", { items: [node("container.startArea"), node("container.targetArea", { items: [block] }), node("container.endArea")] }),
  };
};
const M81 = { name: "M 81", target: { raDeg: 148.888, decDeg: 69.065, epoch: "j2000" } };
const loaded = async (daemon: Daemon): Promise<Json & { params: { name: string; target: { raDeg: number; decDeg: number } }; items: { params: Json }[] }> => {
  const find = (node: Json): Json | undefined => (node.id === TARGET ? node : ((node.items as Json[]) ?? []).map(find).find(Boolean));
  return find((await daemon.api<{ root: Json }>("GET", "/sequencer/tree")).root) as never;
};

test.describe("atlas", () => {
  let daemon: Daemon;
  test.beforeAll(async () => {
    daemon = await startDaemon({ config: CONFIG });
    for (const kind of ["camera", "mount"]) await daemon.api("PUT", `/devices/${kind}/connection`, {});
    await expect.poll(async () => (await daemon.api<{ connected: boolean }>("GET", "/devices/mount")).connected).toBe(true);
    if ((await daemon.api<{ status: { atPark: boolean } }>("GET", "/devices/mount")).status.atPark) await daemon.api("POST", "/devices/mount/unpark");
    await daemon.api("POST", "/site/sync", { latitudeDeg: 48.3, longitudeDeg: 11.9, elevationM: 480, source: "device", confirm: true });
    await expect.poll(async () => (await daemon.api<{ latitudeDeg: number }>("GET", "/site")).latitudeDeg).toBe(48.3);
  });
  test.afterAll(async () => daemon?.stop());

  test("the catalogues are fetched once and stay in the browser", async ({ page }) => {
    const exports: string[] = [];
    page.on("request", (request) => request.url().includes("/catalog/export/") && exports.push(request.url()));
    await open(page, `${daemon.url}/#/atlas`);
    expect(exports).toHaveLength(2);
    await page.waitForTimeout(500);
    await page.reload();
    await expect(page.getByRole("toolbar")).toBeVisible({ timeout: 30_000 });
    expect(exports).toHaveLength(2);
  });

  test("a failed download says why and can be repeated", async ({ page }) => {
    await page.route("**/catalog/export/**", (route) => route.abort());
    await page.goto(`${daemon.url}/#/atlas`);
    await expect(page.getByText("The catalogues could not be loaded")).toBeVisible();
    await page.unroute("**/catalog/export/**");
    await page.getByRole("button", { name: "Try again" }).click();
    await expect(page.getByRole("toolbar")).toBeVisible({ timeout: 30_000 });
  });

  test("find an object, slew there and preview another time", async ({ page }) => {
    await page.setViewportSize(SIZES[0]!);
    await open(page, `${daemon.url}/#/atlas`);
    await choose(page);
    await expect(page.getByTestId("atlas-object")).toContainText("never sets");
    await button(page, "Slew").click();
    const dialog = page.getByRole("dialog");
    if (await dialog.isVisible().catch(() => false)) await dialog.getByRole("button", { name: "Slew" }).click();
    await expect(page.getByTestId("motion")).toBeVisible();
    await shot(page, "slewing");

    await tool(page, "Time").click();
    await button(page, "+ 1 h").click();
    await expect(page.getByText(/^Time preview: /)).toBeVisible();
    await shot(page, "time");
    await button(page, "Close").click();
    await page.getByRole("button", { name: /Bode|M81/ }).click();
    await expect(page.getByText("The telescope does not move during the time preview.").first()).toBeVisible();
    await page.getByRole("button", { name: "Now", exact: true }).click();
    await expect(page.getByText(/^Time preview: /)).toHaveCount(0);
  });

  test("move the frame, turn it and save it alone and as a mosaic", async ({ page }) => {
    await page.setViewportSize(SIZES[1]!);
    await open(page, `${daemon.url}/#/atlas`);
    await choose(page);
    await button(page, "Framing").click();
    const before = await place(page).innerText();
    await button(page, "Move frame").click();
    await button(page, "Up").click();
    await expect(place(page)).toContainText("off the object");
    await button(page, "Restore").click();
    await expect(place(page)).toHaveText(before);

    // Press and hold sets the centre.
    await button(page, "Move frame").click();
    const box = (await map(page).boundingBox())!;
    await page.mouse.move(box.x + box.width / 2 + 40, box.y + box.height / 2 + 60);
    await page.mouse.down();
    await page.waitForTimeout(900);
    await page.mouse.up();
    await expect(place(page)).toContainText("off the object");
    await button(page, "Apply").click();

    const angle = page.getByRole("textbox", { name: "Exact camera angle" });
    await angle.fill("30");
    await angle.press("Enter");
    await page.getByRole("textbox", { name: "Target name" }).fill("Frame test");
    await button(page, "Save").click();
    type Saved = { name: string; rotationDeg?: number }[];
    const saved = async (name: string) => (await daemon.api<Saved>("GET", "/targets")).filter((item) => item.name.startsWith(name));
    await expect.poll(async () => (await saved("Frame test"))[0]?.rotationDeg).toBe(30);

    await page.getByText("Mosaic", { exact: true }).click();
    for (const name of ["Columns", "Rows"]) {
      const field = page.getByRole("textbox", { name });
      await field.fill("2");
      await field.press("Enter");
    }
    await page.getByRole("textbox", { name: "Target name" }).fill("Mosaic test");
    await shot(page, "mosaic");
    await button(page, "Save mosaic").click();
    await expect.poll(async () => (await saved("Mosaic test")).length).toBe(4);
  });

  test("tonight's best can be chosen", async ({ page }) => {
    await page.setViewportSize(SIZES[0]!);
    await open(page, `${daemon.url}/#/atlas`);
    await tool(page, "Visible tonight").click();
    const first = page.getByRole("list", { name: "Visible tonight" }).getByRole("button").first();
    await expect(first).toContainText(/up to \d+° at/, { timeout: 20_000 });
    await shot(page, "tonight");
    await first.click();
    await expect(page.getByTestId("atlas-object")).toBeVisible();
  });

  test("a target of the sequence is written back, never over a change", async ({ page }) => {
    await page.setViewportSize(SIZES[1]!);
    await daemon.api("POST", "/sequencer/load", sequence(M81));
    await open(page, `${daemon.url}/#/atlas?seq=${TARGET}`);
    await expect(page.getByRole("heading", { name: "Editing M 81" })).toBeVisible();
    await button(page, "Up").click();
    const angle = page.getByRole("textbox", { name: "Exact camera angle" });
    await expect(angle).toHaveValue("10");
    await angle.fill("55");
    await angle.press("Enter");
    await shot(page, "sequence");
    await button(page, "Apply to the sequence").click();
    await expect(page.getByText("The framing is now in the sequence.")).toBeVisible();
    const block = await loaded(daemon);
    // Up on the map, a fifth of the field.
    const moved = Math.hypot(block.params.target.decDeg - 69.065, (block.params.target.raDeg - 148.888) * Math.cos((69 * Math.PI) / 180));
    expect(moved).toBeCloseTo(0.04, 2);
    expect(block.items[0]!.params.positionAngleDeg).toBe(55);

    await daemon.api("PATCH", `/sequencer/nodes/${TARGET}`, { params: { name: "Renamed" } });
    await button(page, "Down").click();
    await button(page, "Apply to the sequence").click();
    await expect(page.getByText(/changed in the meantime/)).toBeVisible();
    expect((await loaded(daemon)).params).toMatchObject({ name: "Renamed", target: block.params.target });

    await daemon.api("POST", "/sequencer/load", sequence({ name: "Empty" }));
    await page.goto(`${daemon.url}/#/atlas?seq=${TARGET}`);
    await expect(page.getByText("This sequence target has no coordinates yet.")).toBeVisible();
    await page.goto(`${daemon.url}/#/atlas?seq=${randomUUID()}`);
    await expect(page.getByText("This target is no longer in the sequence.")).toBeVisible();
  });

  test("other screens lead to the atlas", async ({ page }) => {
    await page.setViewportSize(SIZES[1]!);
    await daemon.api("POST", "/targets", { name: "My galaxy", raDeg: 148.888, decDeg: 69.065 });
    await open(page, `${daemon.url}/#/atlas?name=Nowhere&ra=999&dec=0`);
    await expect(page.getByText("Nowhere has no valid coordinates.")).toBeVisible();
    await page.goto(`${daemon.url}/#/targets`);
    await page.getByRole("button", { name: "Show My galaxy in Celestia Atlas" }).click();
    await expect(page.getByRole("heading", { name: "My galaxy" })).toBeVisible({ timeout: 30_000 });

    await daemon.api("POST", "/sequencer/load", sequence(M81));
    await page.goto(`${daemon.url}/#/sequence/tree`);
    await page.getByRole("button", { name: /M 81/ }).first().click();
    await page.getByRole("dialog").getByRole("button", { name: "Edit framing in Celestia Atlas" }).click();
    await expect(page.getByRole("heading", { name: "Editing M 81" })).toBeVisible({ timeout: 30_000 });
  });

  test("settings stay, and the keyboard moves the map", async ({ page }) => {
    await page.setViewportSize(SIZES[2]!);
    await open(page, `${daemon.url}/#/atlas`);
    await tool(page, "Layers").click();
    const grid = page.getByRole("switch", { name: "RA and Dec grid" });
    await grid.click();
    await page.reload();
    await expect(page.getByRole("toolbar")).toBeVisible({ timeout: 30_000 });
    await tool(page, "Layers").click();
    await expect(grid).toBeChecked();
    await page.keyboard.press("Escape");
    await expect(page.getByRole("heading", { name: "Layers" })).toHaveCount(0);
    await expect(tool(page, "Layers")).toBeFocused();

    await tool(page, "Framing").click();
    await page.locator("main section").getByText("Map centre").click();
    const before = await place(page).innerText();
    await map(page).focus();
    await page.keyboard.press("ArrowRight");
    await expect(place(page)).not.toHaveText(before);
  });

  for (const theme of ["dark", "night", "day"]) {
    for (const size of SIZES) {
      test(`${theme} at ${size.width}x${size.height} is readable and fits`, async ({ page }) => {
        await page.setViewportSize(size);
        await prefer(page, "theme", theme);
        await prefer(page, "locale", "de");
        await open(page, `${daemon.url}/#/atlas?obj=M81`);
        await expect(page.getByTestId("atlas-object")).toBeVisible();
        expect(await overflow(page)).toEqual([]);
        expect(await violations(page)).toEqual([]);
        await expect(page.getByText(/^DSS2 Color: /)).toBeVisible();
        await shot(page, `${theme}-object`);
        for (const [name, key] of [["Bildausschnitt", "frame"], ["Ebenen", "layers"], ["Zeit", "time"], ["Heute Nacht sichtbar", "best"]] as const) {
          await tool(page, name).click();
          await expect(page.locator("main section").getByRole("heading", { name, exact: true })).toBeVisible();
          if (key === "best") await expect(page.getByRole("list", { name })).toBeVisible();
          expect(await overflow(page), key).toEqual([]);
          expect(await violations(page), key).toEqual([]);
          await shot(page, `${theme}-${key}`);
        }
      });
    }
  }
});
