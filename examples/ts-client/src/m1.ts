// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { on } from "node:events";
import { createWriteStream } from "node:fs";
import { mkdir, open, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { Readable } from "node:stream";
import { pipeline } from "node:stream/promises";
import WebSocket from "ws";
import type { components, paths } from "./api.js";

type Schemas = components["schemas"];
type Job = Schemas["Job"];
type EventFrame = Schemas["EventFrame"];
type Frame = EventFrame | Schemas["ServerControl"];
type Capture = paths["/imaging/captures"]["post"]["requestBody"]["content"]["application/json"];
type Slew = paths["/devices/mount/slew"]["post"]["requestBody"]["content"]["application/json"];
type Device = paths["/devices/{kind}"]["get"]["responses"][200]["content"]["application/json"];

const root = (process.env.FERROSKY_URL || "http://127.0.0.1:7420").replace(/\/$/, "");
const base = new URL(`${root}/api/v1/`);
if (base.protocol !== "http:" && base.protocol !== "https:") {
  throw new Error("FERROSKY_URL must be an HTTP(S) daemon root URL");
}
const token = process.env.FERROSKY_TOKEN;
const authorization = token ? { Authorization: `Bearer ${token}` } : undefined;
const output = process.argv[2] || "../../target/m1-ts";

async function request(path: string, init?: RequestInit): Promise<Response> {
  const response = await fetch(new URL(path, base), {
    ...init,
    headers: { ...authorization, ...init?.headers },
    signal: AbortSignal.timeout(45_000),
  });
  if (!response.ok) {
    throw new Error(`${init?.method ?? "GET"} ${path} failed (${response.status}): ${await response.text()}`);
  }
  return response;
}

async function json<T>(path: string, init?: RequestInit): Promise<T> {
  const response = await request(path, init);
  return (await response.json()) as T;
}

async function job(path: string, method: "POST" | "PUT", body: object): Promise<Job> {
  const prefer = { Prefer: "wait=5" };
  const deadline = Date.now() + 30_000;
  let current = await json<Job>(path, {
    method,
    headers: { ...prefer, "Content-Type": "application/json" },
    body: JSON.stringify(body),
  });
  while (current.state === "queued" || current.state === "running") {
    if (Date.now() >= deadline) throw new Error(`Job ${current.id} did not finish in time`);
    current = await json<Job>(`jobs/${current.id}`, { headers: prefer });
  }
  if (current.state !== "succeeded") {
    throw new Error(`Job ${current.id} ${current.state}: ${current.error?.detail ?? ""}`);
  }
  return current;
}

async function withEvents<T>(
  resumeAfter: number,
  observe: (nextEvent: () => Promise<EventFrame>, sessionId: string) => Promise<T>,
): Promise<T> {
  const url = new URL("ws", base);
  url.protocol = base.protocol === "https:" ? "wss:" : "ws:";
  const socket = new WebSocket(url, "ferrosky.v1", {
    headers: authorization,
    handshakeTimeout: 5_000,
  });
  const messages = on(socket, "message", {
    close: ["close"],
    signal: AbortSignal.timeout(45_000),
  });
  async function nextFrame(): Promise<Frame> {
    const message = await messages.next();
    if (message.done) throw new Error("Ferrosky closed the event stream");
    const frame = JSON.parse(String(message.value[0])) as Frame;
    if ("op" in frame && frame.op === "error") throw new Error(frame.problem.detail ?? "WebSocket command rejected");
    if ("op" in frame && frame.op === "gap") throw new Error(`Missed events ${frame.from}–${frame.to}`);
    return frame;
  }
  try {
    const hello = await nextFrame();
    if (!("op" in hello) || hello.op !== "hello") throw new Error("Expected WebSocket hello");
    const subscribe: Schemas["ClientMsg"] = {
      op: "subscribe",
      id: "m1",
      topics: ["device.*", "job.*", "image.*"],
      resumeAfter,
    };
    socket.send(JSON.stringify(subscribe));
    const ack = await nextFrame();
    if (!("op" in ack) || ack.op !== "subscribed") throw new Error("Expected subscription acknowledgement");
    let lastSeq = resumeAfter;
    return await observe(async () => {
      const frame = await nextFrame();
      if (!("seq" in frame) || frame.seq <= lastSeq) throw new Error("Expected an increasing event sequence");
      lastSeq = frame.seq;
      return frame;
    }, hello.sessionId);
  } finally {
    // The iterator handles errors until observation ends. An error during close needs a listener too.
    socket.on("error", () => {});
    socket.close();
    await messages.return?.();
  }
}

async function captureFlow(): Promise<string> {
  const system = await json<Schemas["SystemInfo"]>("system/info");
  if (!system.features.includes("sim")) throw new Error("Start ferroskyd with --sim before running this example");
  console.log(`Connected to ${system.instance.name} on port ${system.instance.port}`);

  const initial = await json<Schemas["EventsResponse"]>("events?topics=");
  const live = await withEvents(initial.lastSeq, async (nextEvent, sessionId) => {
    const camera = await json<Device>("devices/camera");
    await job("devices/camera/connection", "PUT", { deviceId: "sim:camera" });
    await job("devices/mount/connection", "PUT", { deviceId: "sim:mount" });
    const mount = await json<Device>("devices/mount");
    const status = mount.status as Schemas["MountStatusDto"] | null;
    if (!status) throw new Error("The mount has no connected status");
    const position = status.coordinatesJ2000 ?? status.coordinates;
    const slew: Slew = { target: { ...position, raDeg: (position.raDeg + 2) % 360 } };
    await job("devices/mount/slew", "POST", slew);
    const connected = new Set<string>();
    if (camera.connected) connected.add("camera");
    while (true) {
      const frame = await nextEvent();
      if (frame.topic === "device.state") {
        console.log(JSON.stringify(frame));
        const state = frame.data as Schemas["DeviceStateEvent"];
        if (state.connected) connected.add(state.kind);
        if (connected.has("camera") && connected.has("mount")) {
          return { cursor: frame.seq, sessionId };
        }
      }
    }
  });

  // Capture between sessions, then resume to replay the image lifecycle.
  const capture: Capture = { exposureS: 1, save: true, type: "light" };
  const finished = await job("imaging/captures", "POST", capture);
  const imageId = (finished.result as Schemas["CaptureResult"] | null)?.imageId;
  if (!imageId) throw new Error("Capture returned no image ID");
  await withEvents(live.cursor, async (nextEvent, sessionId) => {
    if (sessionId !== live.sessionId) throw new Error("The daemon restarted during the example");
    let captured = false;
    while (true) {
      const frame = await nextEvent();
      if (frame.topic === "image.captured" || frame.topic === "image.saved") {
        const image = frame.data as Schemas["ImageSummary"];
        if (image.id === imageId) {
          if (frame.topic === "image.saved") {
            if (!captured) throw new Error("image.saved arrived before image.captured");
            console.log(JSON.stringify(frame));
            return;
          }
          captured = true;
        }
      }
    }
  });
  return imageId;
}

async function download(imageId: string) {
  await mkdir(output, { recursive: true });
  const previewPath = join(output, `${imageId}.jpg`);
  const fitsPath = join(output, `${imageId}.fits`);
  const preview = await request(`images/${imageId}/preview?format=jpeg&width=1280`);
  const bytes = new Uint8Array(await preview.arrayBuffer());
  if (bytes[0] !== 0xff || bytes[1] !== 0xd8) throw new Error("Preview is not a JPEG");
  await writeFile(previewPath, bytes);
  const fits = await request(`images/${imageId}/file`);
  if (!fits.body) throw new Error("FITS download returned an empty body");
  await pipeline(Readable.fromWeb(fits.body), createWriteStream(fitsPath));
  const file = await open(fitsPath);
  try {
    const signature = Buffer.alloc(8);
    await file.read(signature);
    if (signature.toString("ascii") !== "SIMPLE  ") throw new Error("Download is not a FITS file");
  } finally {
    await file.close();
  }
  console.log(`Wrote ${previewPath}\nWrote ${fitsPath}`);
}

try {
  await download(await captureFlow());
} catch (error) {
  console.error(error);
  process.exitCode = 1;
}
