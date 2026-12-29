// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
//
// Starts a real `ferroskyd` with simulator devices for one test: fresh temporary directory,
// loopback only, mDNS off, an own instance name and port, serving the production build from
// `web/dist`. `stop()` ends exactly the process it started.
//
//   const daemon = await startDaemon();            // loopback is trusted: no login
//   const daemon = await startDaemon({ login: true }); // trustLoopback = false
//   await page.goto(daemon.url);
//   await daemon.api("PUT", "/devices/camera/connection", {});   // admin token
//   await daemon.kill(); await daemon.restart();
//   await daemon.stop();

import { spawn, type ChildProcess } from "node:child_process";
import { existsSync } from "node:fs";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const BINARY =
  process.env.FERROSKYD ??
  fileURLToPath(new URL("../../target/agents/web/ferroskyd.exe", import.meta.url));
const DIST = process.env.WEB_DIST
  ? resolve(process.env.WEB_DIST)
  : fileURLToPath(new URL("../dist", import.meta.url));

export interface Daemon {
  /** Origin that serves the web interface, without a trailing slash. */
  url: string;
  instance: string;
  /** Admin token of the first start. */
  token: string;
  /** Call the API with the admin token; returns the JSON body and throws on an error status. */
  api<T = unknown>(method: string, path: string, body?: unknown): Promise<T>;
  /** End the process; the data directory stays for `restart`. */
  kill(): Promise<void>;
  restart(): Promise<void>;
  stop(): Promise<void>;
}

/** A free loopback port that is never the default daemon's. */
function freePort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const server = createServer();
    server.on("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const address = server.address();
      const port = typeof address === "object" && address ? address.port : 0;
      server.close(() => resolve(port === 7420 ? freePort() : port));
    });
  });
}

const toml = (path: string) => JSON.stringify(path.replaceAll("\\", "/"));

export async function startDaemon(
  options: {
    login?: boolean;
    /** A fixed instance name, for pictures; tests get a random one. */
    instance?: string;
    /** Pixels of the simulated camera; the default is small and fast, but may show only a few stars. */
    sensor?: readonly [number, number];
    /** An empty catalogue folder, so that a debug build does not take the packs of the checkout. */
    noCatalog?: boolean;
    /** Extra configuration: `top` before the first table, `tables` after the last. */
    config?: { top?: string[]; tables?: string[] };
  } = {},
): Promise<Daemon> {
  if (!existsSync(join(DIST, "index.html"))) throw new Error("run `npm run build` first");
  const root = await mkdtemp(join(tmpdir(), "ferrosky-web-"));
  const instance = options.instance ?? `web-e2e-${Math.random().toString(36).slice(2, 8)}`;
  if (options.noCatalog) await mkdir(join(root, instance, "catalog"), { recursive: true });
  const port = await freePort();
  const config = join(root, "ferroskyd.toml");
  await writeFile(
    config,
    [
      ...(options.config?.top ?? []),
      // Named, or the daemon takes the catalogue that lies beside its program.
      ...(options.noCatalog ? [`catalog_dir = ${toml(join(root, instance, "catalog"))}`] : []),
      "[security]",
      'bind = ["127.0.0.1"]',
      `trust_loopback = ${!options.login}`,
      "[api]",
      `staticDir = ${toml(DIST)}`,
      "[api.mdns]",
      "enabled = false",
      "[alpaca]",
      "discover = false",
      "[ascom]",
      "enabled = false",
      "[paths]",
      `claim_runtime_dir = ${toml(join(root, "claims"))}`,
      "[sim.camera]",
      `width = ${options.sensor?.[0] ?? 320}`,
      `height = ${options.sensor?.[1] ?? 240}`,
      ...(options.config?.tables ?? []),
      "",
    ].join("\n"),
  );

  let child: ChildProcess | null = null;
  let token = "";

  function start(): Promise<void> {
    const args = ["--data-dir", root, "--config", config, "--instance", instance];
    const next = spawn(BINARY, [...args, "--port", String(port), "--sim"], {
      env: { ...process.env, RUST_LOG: "warn" },
      stdio: ["ignore", "pipe", "pipe"],
      windowsHide: true,
    });
    child = next;
    return new Promise((resolve, reject) => {
      let output = "";
      const timer = setTimeout(() => reject(new Error(`ferroskyd not ready: ${output}`)), 30_000);
      const read = (chunk: Buffer) => {
        if (output.length > 20_000) return;
        output += chunk.toString();
        token ||= /initial admin token \(shown once\): (\S+)/.exec(output)?.[1] ?? "";
        if (output.includes(`instance ${instance} listening on http://`)) {
          clearTimeout(timer);
          resolve();
        }
      };
      next.stdout.on("data", read);
      next.stderr.on("data", read);
      next.on("error", reject);
      next.on("exit", (code) => {
        clearTimeout(timer);
        reject(new Error(`ferroskyd exited with ${code}: ${output}`));
      });
    });
  }

  async function kill(): Promise<void> {
    const running = child;
    child = null;
    if (!running || running.exitCode !== null || running.signalCode !== null) return;
    await new Promise((resolve) => {
      running.once("exit", resolve);
      running.kill();
    });
  }

  async function stop(): Promise<void> {
    await kill();
    await rm(root, { recursive: true, force: true, maxRetries: 5 });
  }

  try {
    await start();
  } catch (error) {
    await stop();
    throw error;
  }

  const url = `http://127.0.0.1:${port}`;
  return {
    url,
    instance,
    token,
    async api<T>(method: string, path: string, body?: unknown): Promise<T> {
      const response = await fetch(`${url}/api/v1${path}`, {
        method,
        headers: {
          Authorization: `Bearer ${token}`,
          "Content-Type": path.endsWith("/settings") && method === "PATCH" ? "application/merge-patch+json" : "application/json",
        },
        ...(body === undefined ? {} : { body: JSON.stringify(body) }),
      });
      const text = await response.text();
      if (!response.ok) throw new Error(`${method} ${path}: ${response.status} ${text}`);
      return (text ? JSON.parse(text) : null) as T;
    },
    kill,
    restart: start,
    stop,
  };
}
