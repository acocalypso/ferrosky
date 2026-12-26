// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// A short night on the simulator: build a sequence, run it, follow its events and list its images.
import type { paths } from "./api.js";
import { events, get, job, send, type Schemas } from "./client.js";

type BuildSpec = paths["/sequences/build"]["post"]["requestBody"]["content"]["application/json"];

const system = await get("/system/info");
if (!system.features.includes("sim")) throw new Error("Start ferroskyd with --sim before running this example");

const devices = { camera: "sim:camera", mount: "sim:mount", "filter-wheel": "sim:filter-wheel", focuser: "sim:focuser" };
for (const [kind, deviceId] of Object.entries(devices)) {
  await job("PUT", `devices/${kind}/connection`, { deviceId });
}

// The simulator draws stars anywhere, so the field the mount points at will do.
const mount = (await get("/devices/{kind}".replace("{kind}", "mount") as "/devices/{kind}")).status as Schemas["MountStatusDto"];
const position = mount.coordinatesJ2000 ?? mount.coordinates;

const spec: BuildSpec = {
  targets: [
    {
      name: "Example field",
      coordinates: { raDeg: position.raDeg, decDeg: position.decDeg },
      plan: { rows: [{ exposureS: 0.5, count: 3, filter: null }] },
    },
  ],
  options: { acquisition: "slew", meridianFlip: false, unparkAtStart: true },
};
const sequence = (await (await send("POST", "sequences/build", spec)).json()) as Schemas["SequenceDoc"];

// Take the cursor before the start, so no event of the run is missed.
const cursor = (await get("/events", { topics: "" })).lastSeq;
await send("POST", "sequencer/load", sequence);
await send("POST", "sequencer/start", {});

let status = "";
for await (const event of events(["sequence.*", "image.saved"], cursor, 120)) {
  if (event.topic === "image.saved") {
    const image = event.data as Schemas["ImageSummary"];
    console.log(`Image ${image.id}`);
  } else if (event.topic === "sequence.state") {
    const state = event.data as Schemas["State"];
    if (state.status !== status) console.log(`Sequence ${state.status}`);
    status = state.status;
    if (state.error) throw new Error(state.error);
    if (status === "finished") break;
  }
}

const images = await get("/images", { limit: "3", type: "light" });
if (images.items.length !== 3) throw new Error(`Expected 3 light frames, got ${images.items.length}`);
