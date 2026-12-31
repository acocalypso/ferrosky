// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// Live device states and the pending state of actions.

import { ApiProblem, api, unwrap, type Schemas } from "$core/api";
import { problemText, t } from "$core/i18n.svelte";
import { runJob, type Job, type JobRun } from "$core/jobs.svelte";
import { resource, type Resource } from "$core/resource.svelte";
import { session } from "$core/session.svelte";
import { toast } from "$ui";
import { pathOf, type Kind } from "./kinds";

export type CameraState = Schemas["DeviceStateDto_CameraCapabilitiesDto_CameraStatusDto"];
export type MountState = Schemas["DeviceStateDto_MountCapabilitiesDto_MountStatusDto"];
export type FocuserState = Schemas["DeviceStateDto_FocuserCapabilitiesDto_FocuserStatusDto"];
export type FilterWheelState = Schemas["DeviceStateDto_FilterWheelCapabilitiesDto_FilterWheelStatusDto"];
export type RotatorState = Schemas["DeviceStateDto_RotatorCapabilitiesDto_RotatorStatusDto"];
export type DomeState = Schemas["DeviceStateDto_DomeCapabilitiesDto_DomeStatusDto"];
export type FlatState = Schemas["DeviceStateDto_FlatDeviceCapabilitiesDto_FlatDeviceStatusDto"];
export type SwitchState = Schemas["DeviceStateDto_SwitchCapabilitiesDto_SwitchStatusDto"];
export type WeatherState = Schemas["DeviceStateDto_WeatherCapabilitiesDto_WeatherStatusDto"];
export type SafetyState = Schemas["DeviceStateDto_SafetyMonitorCapabilitiesDto_SafetyMonitorStatusDto"];
export type AnyState = Schemas["DeviceStateDto_AnyJson_AnyJson"];

export function deviceState(kind: Kind): Resource<AnyState> {
  return resource<AnyState>(
    async (signal) =>
      (await unwrap(
        api.GET("/devices/{kind}", { params: { path: { kind: pathOf(kind) } }, signal }),
      )) as unknown as AnyState,
    {
      topics: ["device.state", "device.connected", "device.disconnected", "device.faulted", "device.namesChanged", "profile.activated"],
      reduce: (data, event) => {
        if (event.topic === "profile.activated" || event.topic === "device.namesChanged") return undefined;
        if (event.data.kind !== kind) return data;
        if (event.topic !== "device.state") return undefined;
        // Connected or not changes capabilities too: reload then.
        if (event.data.connected !== data.connected) return undefined;
        return { ...data, status: event.data.status } as AnyState;
      },
    },
  );
}

/** Why nothing can be changed right now, or `undefined`. */
export function blocked(): string | undefined {
  if (session.phase !== "online") return t("equipment.offline");
  if (!session.can("control")) return t("equipment.needControl");
  return undefined;
}

export function fail(error: unknown): void {
  toast({ tone: "danger", text: problemText(error) });
}

const isJob = (value: unknown): value is Job =>
  typeof value === "object" && value !== null && "state" in value && "resources" in value;

/** Pending requests and running jobs of one card, by key. */
export function actions(done?: () => void) {
  const busy = $state<Record<string, boolean>>({});
  let runs = $state.raw<Record<string, JobRun>>({});

  /** A request that answers when it is done. */
  async function run(key: string, request: () => Promise<unknown>): Promise<boolean> {
    if (busy[key]) return false;
    busy[key] = true;
    try {
      await request();
      return true;
    } catch (error) {
      fail(error);
      return false;
    } finally {
      busy[key] = false;
      done?.();
    }
  }

  /** A request that may answer with a job (202) or with the new state (200). */
  function job(key: string, request: () => Promise<unknown>): void {
    if (runs[key]?.running) return;
    const next = runJob(async () => {
      const answer = await request();
      if (isJob(answer)) return answer;
      return { id: "", kind: key, state: "succeeded", progress: {}, resources: [], createdAt: "" } as Job;
    });
    runs = { ...runs, [key]: next };
    next.done
      .catch((error: unknown) => {
        // A failed or cancelled job is announced by the shell; a refused start is not.
        if (!next.job && !(error instanceof ApiProblem && error.reason === "operation-cancelled")) fail(error);
      })
      .finally(() => done?.());
  }

  return {
    run,
    job,
    busy: (key: string): boolean => busy[key] === true || runs[key]?.running === true,
    progress: (key: string): JobRun | null => (runs[key]?.running ? runs[key] : null),
  };
}

export type Actions = ReturnType<typeof actions>;
