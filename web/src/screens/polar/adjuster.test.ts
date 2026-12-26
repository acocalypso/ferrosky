// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { afterEach, describe, expect, it } from "vitest";
import { setLocale } from "$core/i18n.svelte";
import {
  addressOf,
  choiceOf,
  motorsAligning,
  moveStep,
  moveSteps,
  needsCapConfirm,
  same,
  stateText,
  stepText,
  type Option,
  type Settings,
} from "./adjuster";
import { adjuster, step } from "./adjuster.fixture";
import { EMPTY, type Session } from "./model";
import { reduce } from "./session";

afterEach(() => setLocale("en"));

const oapa: Option = { kind: "oapa", name: "OAPA", serial: true, network: true, defaultAddress: "oapa.local" };
const upa: Option = { kind: "avalonUpa", name: "UPA", serial: true, network: false };

describe("setup choice", () => {
  it("starts with the first device and needs a port where there is only USB", () => {
    const dto = adjuster({ kind: "none", available: [upa] });
    const choice = choiceOf(dto);
    expect(choice.kind).toBe("avalonUpa");
    expect(addressOf(choice, upa)).toBeNull();
    expect(addressOf({ ...choice, port: "COM3" }, upa)).toBe("COM3");
  });

  it("tells a saved port from a host, and a default address may stay empty", () => {
    expect(choiceOf(adjuster({ kind: "oapa", address: "COM3", available: [oapa] })).network).toBe(false);
    const network = choiceOf(adjuster({ kind: "oapa", address: "10.0.0.2", available: [oapa] }));
    expect(network).toMatchObject({ network: true, host: "10.0.0.2", port: "" });
    expect(addressOf({ ...network, host: " " }, oapa)).toBe("");
    expect(addressOf(network, undefined)).toBe("");
  });
});

describe("state and moves", () => {
  it("offers only the lengths the adjuster accepts", () => {
    expect(moveSteps(15)).toEqual([1, 5, 15]);
    expect(moveStep(null, 60)).toBe(5);
    expect(moveStep(60, 15)).toBe(5);
    expect(moveStep(null, 3)).toBe(3);
  });

  it("says what the adjuster does", () => {
    expect(stateText(adjuster())).toBe("connected, at rest");
    expect(stateText(adjuster({ connected: false }))).toBe("not connected");
    expect(stateText(adjuster({ operation: "home" }))).toBe("returning to the home position");
  });

  it("knows when the motors align", () => {
    expect(motorsAligning(adjuster(), step())).toBe(true);
    expect(motorsAligning(adjuster({ automatic: false }), step())).toBe(false);
    expect(motorsAligning(adjuster(), step({ automatic: false }))).toBe(false);
    expect(motorsAligning(null, step())).toBe(false);
  });
});

describe("the line of an alignment", () => {
  it("names moves, known reasons and reasons of the daemon", async () => {
    await setLocale("de");
    expect(stepText(step())).toBe("Motoren: Azimut +2,1′, Höhe -0,8′ bewegt.");
    expect(stepText(step({ probe: true }))).toContain("Probebewegung");
    expect(stepText(step({ outcome: "held", reason: "within-tolerance" }))).toBe(
      "Motoren: keine Bewegung, der Fehler liegt innerhalb der Toleranz.",
    );
    expect(stepText(step({ outcome: "failed", reason: "polar-adjuster-lost" }))).toContain("Verbindung");
    expect(stepText(step({ outcome: "skipped", reason: "new-one", detail: "as told" }))).toBe(
      "Motoren: Messung übersprungen, as told",
    );
  });
});

describe("settings", () => {
  it("compares by value and asks only for a raised, large OAPA cap", () => {
    expect(same({ a: 1, b: { c: 2 } }, { b: { c: 2 }, a: 1 })).toBe(true);
    expect(same({ a: 1 }, { a: 1, b: 2 })).toBe(false);
    const dto = adjuster({ kind: "oapa", settings: { oapa: { moveCapArcmin: 90 } } as Settings });
    const cap = (moveCapArcmin: number) => needsCapConfirm(dto, { oapa: { moveCapArcmin } } as Settings);
    expect(cap(120)).toBe(true);
    expect(cap(80)).toBe(false);
    expect(needsCapConfirm(adjuster(), { oapa: { moveCapArcmin: 120 } } as Settings)).toBe(false);
  });
});

describe("events of the adjuster", () => {
  const view = { ...EMPTY, session: { id: "s", status: "running", step: "adjusting" } as Session };
  const event = (topic: string, data: unknown) => ({ seq: 1, at: "2026-12-24T00:00:00Z", topic, data }) as never;

  it("leave the session view alone without a session id", () => {
    expect(reduce(view, event("polar.adjuster", adjuster()))).toBe(view);
    expect(reduce(EMPTY, event("polar.adjuster", adjuster()))).toBe(EMPTY);
  });

  it("keep the latest step in the session", () => {
    expect(reduce(view, event("polar.adjusterStep", step()))?.session?.adjuster?.outcome).toBe("moved");
    expect(reduce(view, event("polar.adjusterStep", step({ sessionId: "other" })))).toBe(view);
  });
});
