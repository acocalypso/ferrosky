// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// Whether the mount may be sent somewhere now, for the targets screen and the atlas.

import { untrack } from "svelte";
import { api, unwrap, type Schemas } from "$core/api";
import { t } from "$core/i18n.svelte";
import { resource } from "$core/resource.svelte";
import { session } from "$core/session.svelte";
import type { SlewState } from "./logic";
import { motion } from "./motion.svelte";

export type MountState = Schemas["DeviceStateDto_MountCapabilitiesDto_MountStatusDto"];

const device = async (kind: "mount" | "camera", signal: AbortSignal) =>
  (await unwrap(api.GET("/devices/{kind}", { params: { path: { kind } }, signal }))) as unknown as MountState;

/** Watches mount, camera, solvers, jobs and sequence. Call it while a component starts. */
export function mountReadiness() {
  const mount = resource((signal) => device("mount", signal), {
    topics: ["device.state", "device.connected", "device.disconnected", "device.faulted"],
    reduce: (data, event) => {
      if (event.data.kind !== "mount") return data;
      if (event.topic !== "device.state" || event.data.connected !== data.connected) return undefined;
      return { ...data, status: event.data.status as MountState["status"] };
    },
  });
  const camera = resource((signal) => device("camera", signal), {
    topics: ["device.connected", "device.disconnected", "device.faulted"],
  });
  const solvers = resource((signal) => unwrap(api.GET("/platesolve/solvers", { signal })), {
    topics: ["platesolve.solversChanged"],
  });
  const jobs = resource(
    async (signal) => (await unwrap(api.GET("/jobs", { params: { query: { state: "running" } }, signal }))).items,
    { topics: ["job.created", "job.finished"] },
  );
  const sequence = resource((signal) => unwrap(api.GET("/sequencer/state", { signal })), {
    topics: ["sequence.state"],
    reduce: (data, event) => ({
      ...data,
      status: (event.data as unknown as Schemas["SequenceRunEvent"]).status,
    }),
  });

  // A slew started before a reload or on another client.
  $effect(() => {
    if (jobs.data) untrack(() => void motion.adopt().catch(() => {}));
  });

  const writeReason = $derived(
    session.phase !== "online" ? t("targets.why.offline") : !session.can("control") ? t("targets.why.scope") : undefined,
  );
  const state = $derived<Omit<SlewState, "level">>({
    online: session.phase === "online",
    control: session.can("control"),
    connected: mount.data?.connected === true,
    parked: mount.data?.status?.atPark === true,
    sequence: sequence.data?.status === "running",
    busy: Boolean(motion.current?.run.running || jobs.data?.some((j) => j.resources.includes("mount"))),
  });
  const centerReason = $derived(
    solvers.data && solvers.data.configured.length === 0
      ? t("targets.why.solver")
      : camera.data?.connected !== true
        ? t("targets.why.camera")
        : undefined,
  );

  return {
    get mount() {
      return mount.data;
    },
    /** Shown data of the mount may be outdated. */
    get stale() {
      return mount.stale;
    },
    get cameraConnected() {
      return camera.data?.connected === true;
    },
    /** Everything but the altitude that decides whether the mount may move. */
    get state() {
      return state;
    },
    /** Why this session cannot change anything now. */
    get writeReason() {
      return writeReason;
    },
    /** What is missing for centring, besides a mount that may move. */
    get centerReason() {
      return centerReason;
    },
  };
}
