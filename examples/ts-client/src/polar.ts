// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { on } from "node:events";
import WebSocket from "ws";
import type { components, paths } from "./api.js";

type Schema = components["schemas"];
type Job = Schema["Job"];
type Message = Schema["EventFrame"] | Schema["ServerControl"];
type Measurement = Schema["PolarMeasurementEvent"];
type Session = Schema["PolarSessionDto"];
type Device = paths["/devices/{kind}"]["get"]["responses"][200]["content"]["application/json"];
type Scope = "camera" | "mount";
type Knobs = { polarAzimuthErrorArcmin: number; polarAltitudeErrorArcmin: number };

const base = new URL("api/v1/", `${(process.env.FERROSKY_URL ?? "http://127.0.0.1:7420").replace(/\/$/, "")}/`);
if (base.protocol !== "http:" && base.protocol !== "https:") {
  throw new Error("FERROSKY_URL must be an HTTP(S) daemon root URL");
}
const token = process.env.FERROSKY_TOKEN;
const authorization = token ? { Authorization: `Bearer ${token}` } : undefined;
const sessions = "polar-alignment/sessions";
const properties = "devices/mount/properties";
const injected: Knobs = { polarAzimuthErrorArcmin: 30, polarAltitudeErrorArcmin: -18 };

async function request(path: string, method = "GET", body?: object, wait = false): Promise<Response> {
  const response = await fetch(new URL(path, base), {
    method,
    headers: {
      ...authorization,
      ...(body ? { "Content-Type": "application/json" } : {}),
      ...(wait ? { Prefer: "wait=5" } : {}),
    },
    body: body ? JSON.stringify(body) : undefined,
    signal: AbortSignal.timeout(15_000),
  });
  if (!response.ok) {
    throw new Error(`${method} ${path} failed (${response.status}): ${await response.text()}`);
  }
  return response;
}

async function connect(kind: Scope): Promise<void> {
  const path = `devices/${kind}/connection`;
  const body = { deviceId: `sim:${kind}` } satisfies Schema["ConnectRequest"];
  let current = (await (await request(path, "PUT", body, true)).json()) as Job;
  const deadline = Date.now() + 20_000;
  while (current.state === "queued" || current.state === "running") {
    if (Date.now() >= deadline) throw new Error(`Connection job ${current.id} timed out`);
    current = (await (await request(`jobs/${current.id}`, "GET", undefined, true)).json()) as Job;
  }
  if (current.state !== "succeeded") {
    throw new Error(`Connection job ${current.id} ${current.state}: ${current.error?.detail ?? ""}`);
  }
}

async function readKnobs(): Promise<Knobs> {
  const page = (await (await request(properties)).json()) as { items: Schema["DevicePropertyDto"][] };
  function read(name: keyof Knobs): number {
    const property = page.items.find((entry) => entry.name === name);
    const value: unknown = property?.value;
    if (!property?.writable || typeof value !== "number") {
      throw new Error(`Expected writable simulator property ${name}`);
    }
    return value;
  }
  return { polarAzimuthErrorArcmin: read("polarAzimuthErrorArcmin"), polarAltitudeErrorArcmin: read("polarAltitudeErrorArcmin") };
}

async function setKnobs(knobs: Knobs): Promise<void> {
  const response = await request(properties, "PATCH", knobs);
  await response.body?.cancel();
}

async function waitForJob(id: string): Promise<void> {
  const deadline = Date.now() + 15_000;
  while (Date.now() < deadline) {
    const job = (await (await request(`jobs/${id}`, "GET", undefined, true)).json()) as Job;
    if (job.state !== "queued" && job.state !== "running") return;
  }
  throw new Error(`Alignment job ${id} did not release its devices`);
}

async function align(): Promise<void> {
  const ws = new URL("ws", base);
  ws.protocol = base.protocol === "https:" ? "wss:" : "ws:";
  const socket = new WebSocket(ws, "ferrosky.v1", { headers: authorization, handshakeTimeout: 5_000 });
  const stream = on(socket, "message", { close: ["close"], signal: AbortSignal.timeout(150_000) });
  let session: Session | undefined;
  let ended = false;

  async function next(): Promise<Message> {
    const item = await stream.next();
    if (item.done) throw new Error("The daemon closed the event stream");
    const msg = JSON.parse(String(item.value[0])) as Message;
    if ("op" in msg && (msg.op === "error" || msg.op === "gap")) {
      throw new Error(msg.op === "error" ? msg.problem.detail ?? "WebSocket rejected subscription" : "Polar events were lost");
    }
    return msg;
  }

  try {
    const hello = await next();
    if (!("op" in hello) || hello.op !== "hello") throw new Error("Expected WebSocket hello");
    socket.send(JSON.stringify({ op: "subscribe", id: "polar", topics: ["polar.*"] } satisfies Schema["ClientMsg"]));
    const subscribed = await next();
    if (!("op" in subscribed) || subscribed.op !== "subscribed") throw new Error("Expected subscription acknowledgement");

    const start = {
      exposureS: 0.25,
      binning: 2,
      manualMode: false,
      start: { altitudeDeg: 58, azimuthDeg: 30 },
      raStepDeg: 30,
      slewRateDegS: 8,
      toleranceArcmin: 1,
      autoFinish: true,
      consecutiveBelowTolerance: 3,
    } satisfies Schema["PolarStartRequest"];
    session = (await (await request(sessions, "POST", start)).json()) as Session;
    console.log(`Session ${session.id}`);
    let adjusted = false;
    let preview = false;
    for (;;) {
      const message = await next();
      if (!("seq" in message)) continue;
      const data = message.data as { sessionId?: string };
      if (data.sessionId !== session.id) continue;
      if (message.topic === "polar.frame" && !preview) {
        const { imageId } = message.data as Schema["PolarFrameEvent"];
        const response = await request(`images/${imageId}/preview?format=png&width=320`);
        const signature = new Uint8Array(await response.arrayBuffer()).subarray(0, 8);
        if (signature.join(",") !== "137,80,78,71,13,10,26,10") {
          throw new Error("The alignment preview is not a PNG image");
        }
        preview = true;
      } else if (message.topic === "polar.measurement") {
        const measurement = message.data as Measurement;
        const { azimuthErrorArcmin: az, altitudeErrorArcmin: alt, totalErrorArcmin: total } = measurement;
        if (measurement.status !== "valid" || az == null || alt == null || total == null) continue;
        console.log(`${measurement.estimation}: az ${az.toFixed(3)}′, alt ${alt.toFixed(3)}′, total ${total.toFixed(3)}′`);
        if (!adjusted) {
          const error = Math.hypot(az - injected.polarAzimuthErrorArcmin, alt - injected.polarAltitudeErrorArcmin);
          if (error > 1) throw new Error(`Initial estimate differs from the injected alignment by ${error.toFixed(3)}′`);
          await setKnobs({ polarAzimuthErrorArcmin: 0, polarAltitudeErrorArcmin: 0 });
          adjusted = true;
        }
      } else if (message.topic === "polar.ended") {
        ended = true;
        const result = message.data as Schema["PolarEndedEvent"];
        if (result.reason !== "completed" || !result.achieved) {
          throw new Error(`Alignment ${result.reason}: ${result.error ?? "target tolerance was not reached"}`);
        }
        if (!adjusted || !preview || !result.final?.autoFinishMet || (result.final.totalErrorArcmin ?? Infinity) > 1) {
          throw new Error("Expected a preview and verified convergence after applying the simulated corrections");
        }
        console.log(`Auto-finished after ${result.final.consecutiveBelowTolerance} confirming measurements`);
        return;
      }
    }
  } finally {
    try {
      if (session) {
        if (!ended) await request(`${sessions}/${session.id}`, "DELETE");
        await waitForJob(session.jobId);
      }
    } finally {
      socket.on("error", () => {});
      socket.close();
      await stream.return?.();
    }
  }
}

const connected: Scope[] = [];
let original: Knobs | undefined;
try {
  for (const kind of ["camera", "mount"] as const) {
    const device = (await (await request(`devices/${kind}`)).json()) as Device;
    if (device.connected && device.device?.id !== `sim:${kind}`) {
      throw new Error(`The ${kind} slot is connected to real equipment. Run this example against a dedicated simulator.`);
    }
    if (!device.connected) {
      await connect(kind);
      connected.push(kind);
    }
  }
  original = await readKnobs();
  await setKnobs(injected);
  await align();
} finally {
  try {
    if (original) await setKnobs(original);
  } finally {
    for (const kind of connected.reverse()) {
      const response = await request(`devices/${kind}/connection`, "DELETE");
      await response.body?.cancel();
    }
  }
}
