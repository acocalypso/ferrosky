// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { randomUUID } from "node:crypto";
import type { components, paths } from "./api.js";

type Schemas = components["schemas"];
type Path = keyof paths;
type JsonContent<T> = T extends { content: { "application/json": infer Value } } ? Value : never;
type Result200<T> = T extends { responses: { 200: infer Response } } ? JsonContent<Response> : never;
type Payload<P extends Path, Method extends "post" | "put"> =
  JsonContent<NonNullable<NonNullable<paths[P][Method]>["requestBody"]>>;
type Device = Result200<paths["/devices/{kind}"]["get"]>;

const kinds = ["rotator", "dome", "flat-device", "switch", "weather", "safety-monitor"] as const;
type Kind = (typeof kinds)[number];

const root = (process.env.FERROSKY_URL || "http://127.0.0.1:7420").replace(/\/$/, "");
const base = new URL(`${root}/api/v1/`);
if (base.protocol !== "http:" && base.protocol !== "https:") {
  throw new Error("FERROSKY_URL must be an HTTP(S) daemon root URL");
}
const token = process.env.FERROSKY_TOKEN;

async function request(path: string, init: RequestInit = {}, expected?: number): Promise<Response> {
  const headers = new Headers(init.headers);
  if (token) headers.set("Authorization", `Bearer ${token}`);
  if (init.body !== undefined) headers.set("Content-Type", "application/json");
  const response = await fetch(new URL(path.slice(1), base), {
    ...init,
    headers,
    signal: AbortSignal.timeout(45_000),
  });
  if (expected === undefined ? !response.ok : response.status !== expected) {
    throw new Error(`${init.method ?? "GET"} ${path} failed (${response.status}): ${await response.text()}`);
  }
  return response;
}

async function get<P extends Path>(path: P, query?: URLSearchParams): Promise<Result200<paths[P]["get"]>> {
  const response = await request(query ? `${path}?${query}` : path);
  return (await response.json()) as Result200<paths[P]["get"]>;
}

async function job(path: string, method: "PUT" | "POST", body?: unknown): Promise<void> {
  const headers = { Prefer: "wait=5" };
  const started = await request(path, { method, headers, body: JSON.stringify(body) });
  let current = (await started.json()) as Schemas["Job"];
  const deadline = Date.now() + 30_000;
  while (current.state === "queued" || current.state === "running") {
    if (Date.now() >= deadline) throw new Error(`Job ${current.id} did not finish in time`);
    const response = await request(`/jobs/${encodeURIComponent(current.id)}`, { headers });
    current = (await response.json()) as Schemas["Job"];
  }
  if (current.state !== "succeeded") {
    throw new Error(`Job ${current.id} ${current.state}: ${current.error?.detail ?? ""}`);
  }
}

function motion<P extends Path>(path: P, body?: Payload<P, "post">): Promise<void> {
  return job(path, "POST", body);
}

async function post<P extends Path>(path: P, body?: Payload<P, "post">): Promise<void> {
  const response = await request(path, { method: "POST", body: JSON.stringify(body) });
  await response.body?.cancel();
}

async function put<P extends Path>(path: P, body: Payload<P, "put">): Promise<void> {
  const response = await request(path, { method: "PUT", body: JSON.stringify(body) });
  await response.body?.cancel();
}

function etag(response: Response): string {
  const value = response.headers.get("ETag");
  if (!value) throw new Error("Response did not include an ETag");
  return value;
}

async function versionedData(): Promise<void> {
  const path = `/client-data/ts-m2/run-${randomUUID()}`;
  type ClientBody = Payload<"/client-data/{clientId}/{key}", "put">;
  const created = await request(path, { method: "PUT", body: JSON.stringify({ step: 1 } satisfies ClientBody) });
  let tag = etag(created);
  await created.body?.cancel();
  try {
    const current = await request(path);
    tag = etag(current);
    console.log("Stored client data", await current.json());
    const updated = await request(path, {
      method: "PUT",
      headers: { "If-Match": tag },
      body: JSON.stringify({ step: 2 } satisfies ClientBody),
    });
    tag = etag(updated);
    console.log("Updated client data", await updated.json());
  } finally {
    await request(path, { method: "DELETE", headers: { "If-Match": tag } }, 204);
  }

  // Send the existing site back unchanged to demonstrate a conditional write.
  const current = await request("/site");
  const site = (await current.json()) as Payload<"/site", "put">;
  const saved = await request("/site", {
    method: "PUT",
    headers: { "If-Match": etag(current) },
    body: JSON.stringify(site),
  });
  console.log("Observing site", await saved.json(), etag(saved));
}

async function device(kind: Kind): Promise<Device> {
  return (await (await request(`/devices/${kind}`)).json()) as Device;
}

async function simulatorEquipment(): Promise<void> {
  // Use a dedicated simulator daemon. Command routes act on the currently connected slot.
  for (const kind of kinds) {
    if ((await device(kind)).connected) throw new Error(`Disconnect ${kind} before running this example`);
  }

  const scan = await request("/devices/rotator/rescan", { method: "POST" });
  const available = (await scan.json()) as Result200<paths["/devices/{kind}/rescan"]["post"]>;
  if (!available.items.some(({ id, backend }) => id === "sim:rotator" && backend === "sim")) {
    throw new Error("The rotator simulator is unavailable");
  }
  const setup = await request("/devices/rotator/setup-dialog", {
    method: "POST",
    body: JSON.stringify({ deviceId: "sim:rotator" } satisfies Schemas["ConnectRequest"]),
  }, 501);
  const problem = (await setup.json()) as Schemas["Problem"];
  if (problem.code !== "not-supported") throw new Error("Expected setup to be unsupported in simulation");
  console.log("Simulator setup", problem.detail);

  const topics = ["rotator.state", "dome.state", "flatDevice.state", "switch.changed", "weather.state", "safety.changed"];
  const { lastSeq } = await get("/events", new URLSearchParams({ topics: "" }));
  const connected: Kind[] = [];
  try {
    for (const kind of kinds) {
      const deviceId = `sim:${kind}`;
      const body: Schemas["ConnectRequest"] = { deviceId };
      await job(`/devices/${kind}/connection`, "PUT", body);
      connected.push(kind);
      const state = await device(kind);
      if (!state.connected || state.device?.id !== deviceId) throw new Error(`Expected ${deviceId} in ${kind}`);
    }

    await motion("/devices/rotator/move", { angleDeg: 15 });
    await motion("/devices/rotator/move-mechanical", { angleDeg: 20 });
    await post("/devices/rotator/sync", { angleDeg: 20 });
    await put("/devices/rotator/reverse", { reversed: false });
    await post("/devices/rotator/halt");

    await motion("/devices/dome/shutter/open");
    await motion("/devices/dome/slew", { azimuthDeg: 35 });
    await post("/devices/dome/sync", { azimuthDeg: 35 });
    await motion("/devices/dome/shutter/close");
    await motion("/devices/dome/park");
    await motion("/devices/dome/home");
    await post("/devices/dome/stop");

    await motion("/devices/flat-device/cover/open");
    await motion("/devices/flat-device/cover/close");
    await post("/devices/flat-device/cover/halt");
    await put("/devices/flat-device/brightness", { brightness: 50 });
    await put("/devices/flat-device/light", { enabled: true });
    await put("/devices/flat-device/light", { enabled: false });

    const { status } = await get("/devices/switch/state");
    const channel = status?.channels.find(({ writable }) => writable);
    if (!channel) throw new Error("The simulator did not expose a writable switch channel");
    const value = channel.value === channel.min ? channel.max : channel.min;
    const setting: Payload<"/devices/switch/channels/{id}", "put"> = { value };
    const changed = await request(`/devices/switch/channels/${encodeURIComponent(channel.id)}`, {
      method: "PUT",
      body: JSON.stringify(setting),
    });
    await changed.body?.cancel();

    for (const kind of kinds) console.log(kind, (await get(`/devices/${kind}/state`)).status);

    const replay = await get("/events", new URLSearchParams({ after: String(lastSeq), topics: topics.join(","), wait: "5" }));
    if (replay.gap) throw new Error("The event cursor is older than the journal");
    for (const { seq, topic } of replay.events) console.log(`Event ${seq} ${topic}`);
  } finally {
    const failures = await Promise.allSettled(connected.reverse().map(async (kind) => {
      if ((await device(kind)).device?.id === `sim:${kind}`) {
        const closed = await request(`/devices/${kind}/connection`, { method: "DELETE" });
        await closed.body?.cancel();
      }
    }));
    for (const result of failures) {
      if (result.status === "rejected") {
        console.error("Simulator disconnect failed", result.reason);
        process.exitCode = 1;
      }
    }
  }
}

try {
  const system = await get("/system/info");
  if (!system.features.includes("sim")) throw new Error("Start ferroskyd with --sim before running this example");
  console.log("Instance", system.instance.name);
  console.log("Capabilities", await get("/system/capabilities"));
  console.log("Metrics", await get("/system/metrics"));
  console.log("Serial ports", await get("/system/serial-ports"));
  await versionedData();
  await simulatorEquipment();
} catch (error) {
  console.error(error);
  process.exitCode = 1;
}
