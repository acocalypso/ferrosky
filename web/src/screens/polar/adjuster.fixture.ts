// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// A configured and connected simulator adjuster for the tests.

import type { Adjuster, Step } from "./adjuster";

const axis = { stepsPerUnit: 100, speed: 5, reversed: false, backlash: 0 };

export const adjuster = (patch: Partial<Adjuster> = {}): Adjuster =>
  ({
    kind: "simulator",
    address: "",
    automatic: true,
    connected: true,
    identity: null,
    capabilities: {
      home: true,
      altitudeBacklash: true,
      selfAligning: false,
      calibration: "none",
      speedMin: 1,
      speedMax: 10,
      maxMoveArcmin: 60,
    },
    status: { state: "Idle", moving: false, position: { azimuthArcmin: 2.5, altitudeArcmin: -1 }, home: null },
    settings: { azimuth: axis, altitude: axis, settleS: 2 },
    gearRatioMissing: [],
    operation: null,
    jobId: null,
    lastError: null,
    moveCapConfirmAboveArcmin: 60,
    available: [{ kind: "simulator", name: "Simulator", serial: false, network: false }],
    ...patch,
  }) as Adjuster;

export const step = (patch: Partial<Step> = {}): Step =>
  ({
    sessionId: "s",
    at: "2026-12-24T00:00:00Z",
    sampleIndex: 1,
    outcome: "moved",
    azimuthArcmin: 2.1,
    altitudeArcmin: -0.8,
    probe: false,
    automatic: true,
    ...patch,
  }) as Step;
