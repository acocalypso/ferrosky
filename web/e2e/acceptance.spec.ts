// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
//
// Acceptance of W1 without fake routes: a real plugin is installed and used in the browser, and a
// run goes on while the network is gone.
import { expect, test, type Page } from "@playwright/test";
import { execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { existsSync } from "node:fs";
import { copyFile, mkdtemp, readdir, readFile, rm } from "node:fs/promises";
import { connect, createServer, type AddressInfo, type Socket } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { startDaemon } from "./daemon";

const repo = (path: string) => fileURLToPath(new URL(`../../${path}`, import.meta.url));
const exe = process.platform === "win32" ? ".exe" : "";
const CLI = process.env.FERROSKY_BIN ?? repo(`target/agents/debug/ferrosky${exe}`);
const HELLO = process.env.FERROSKY_PLUGIN_HELLO_BIN ?? repo(`target/agents/debug/plugin-hello${exe}`);
const SHOTS = process.env.SHOTS;

/** A connection to the daemon that can be cut like a phone that leaves the network. */
async function cable(target: string) {
  const { port } = new URL(target);
  const open = new Set<Socket>();
  let cut = false;
  const server = createServer((client) => {
    if (cut) return void client.destroy();
    const daemon = connect(Number(port), "127.0.0.1");
    for (const [from, to] of [
      [client, daemon],
      [daemon, client],
    ] as const) {
      open.add(from);
      from.pipe(to);
      from.on("error", () => to.destroy());
      from.on("close", () => {
        open.delete(from);
        to.destroy();
      });
    }
  });
  await new Promise<void>((done) => server.listen(0, "127.0.0.1", done));
  return {
    url: `http://127.0.0.1:${(server.address() as AddressInfo).port}`,
    cut() {
      cut = true;
      for (const socket of open) socket.destroy();
    },
    mend() {
      cut = false;
    },
    close() {
      this.cut();
      server.close();
    },
  };
}

const node = (kind: string, extra: object = {}) => ({ id: randomUUID(), kind, ...extra });
const offline = (page: Page) => page.getByText("Offline. The data shown");

test("a run goes on without the browser, which misses no step", async ({ page }) => {
  test.setTimeout(90_000);
  const steps = 14;
  const daemon = await startDaemon();
  const network = await cable(daemon.url);
  try {
    const items = Array.from({ length: steps }, () => node("utility.wait", { params: { durationS: 1 } }));
    await daemon.api("POST", "/sequencer/load", {
      format: "ferrosky.sequence",
      version: 1,
      root: node("container.root", {
        items: [
          node("container.startArea"),
          node("container.targetArea", {
            items: [node("container.deepSkyObject", { params: { name: "M 42" }, items })],
          }),
          node("container.endArea"),
        ],
      }),
    });
    await page.goto(`${network.url}/#/sequence`);
    const status = page.getByTestId("status");
    await expect(status).toHaveText("Ready");
    await daemon.api("POST", "/sequencer/start", {});
    await expect(status).toHaveText("Running");

    // Back while it runs.
    network.cut();
    await expect(offline(page)).toBeVisible();
    await page.waitForTimeout(3_000);
    network.mend();
    await expect(offline(page)).toBeHidden({ timeout: 30_000 });
    await expect(status).toHaveText("Running");

    // Back when it is over.
    network.cut();
    await expect(offline(page)).toBeVisible();
    await expect
      .poll(async () => (await daemon.api<{ status: string }>("GET", "/sequencer/state")).status, { timeout: 40_000 })
      .toBe("finished");
    network.mend();
    await expect(offline(page)).toBeHidden({ timeout: 30_000 });
    await expect(status).toHaveText("Finished");
    const waits = page.getByRole("button", { name: /1 s/ }).filter({ hasText: "Done" });
    await expect(waits).toHaveCount(steps);
    if (SHOTS) await page.screenshot({ path: `${SHOTS}/acceptance-run.png`, fullPage: true });
  } finally {
    network.close();
    await daemon.stop();
  }
});

test("a real plugin is installed from its files and its panel works", async ({ page }) => {
  test.skip(!existsSync(CLI) || !existsSync(HELLO), "build ferrosky and ferrosky-example-plugin-hello first");
  test.setTimeout(120_000);
  const work = await mkdtemp(join(tmpdir(), "ferrosky-hello-"));
  const daemon = await startDaemon();
  try {
    await copyFile(repo("examples/plugin-hello/plugin.toml"), join(work, "plugin.toml"));
    await copyFile(repo("LICENSE"), join(work, "LICENSE"));
    const key = join(work, "author.key");
    const out = join(work, "dist");
    const cli = (...args: string[]) => execFileSync(CLI, ["plugin", ...args], { stdio: "pipe" });
    cli("keygen", key);
    cli("pack", "--dir", work, "--binary", HELLO, "--out", out);
    const archive = (await readdir(out)).find((name) => /\.(zip|gz)$/.test(name))!;
    cli("sign", "--key", key, join(out, archive));
    const publicKey = /RW\S+/.exec(await readFile(`${key}.pub`, "utf8"))![0];
    await daemon.api("PUT", "/devices/camera/connection", {});

    await page.goto(`${daemon.url}/#/system/plugins`);
    const chooser = page.waitForEvent("filechooser");
    await page.getByRole("button", { name: "Choose package and signature" }).click();
    await (await chooser).setFiles([join(out, archive), join(out, `${archive}.minisig`)]);
    await page.getByLabel("Public key of the author").fill(publicKey);
    await page.getByRole("button", { name: "Install", exact: true }).click();
    // The question names what the plugin may do.
    const question = page.getByRole("dialog");
    await expect(question).toContainText("Hello", { timeout: 30_000 });
    await expect(question).toContainText("camera");
    await expect(page.getByText("plugin.install")).toHaveCount(0);
    if (SHOTS) await page.screenshot({ path: `${SHOTS}/acceptance-plugin-question.png` });
    await question.getByRole("button", { name: "Install", exact: true }).click();
    await expect(page.getByText("Installed.", { exact: true })).toBeVisible({ timeout: 30_000 });

    const panel = page.getByRole("region").filter({ hasText: "From the plugin Hello" });
    await panel.scrollIntoViewIfNeeded();
    await panel.getByRole("button", { name: "Measure for 10 seconds" }).click();
    await expect(panel.locator("canvas")).toBeVisible({ timeout: 30_000 });
    await expect(panel).toContainText(/Frames per second\s*\d/, { timeout: 30_000 });
    if (SHOTS) await page.screenshot({ path: `${SHOTS}/acceptance-plugin.png`, fullPage: true });
  } finally {
    await daemon.stop();
    await rm(work, { recursive: true, force: true, maxRetries: 5 });
  }
});
