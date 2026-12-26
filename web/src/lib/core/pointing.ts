// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// Where the back of the phone points: from the app's `SkyPointing` plugin, or from the browser's
// orientation events. Browsers give these only to secure pages (https or this computer).

import { listenNative, native } from "./native";

/** Direction of the back camera. */
export interface Pointing {
  /** North through east. */
  azimuthDeg: number;
  altitudeDeg: number;
  /** Uncertainty of the compass; `null` when the device does not tell. */
  accuracyDeg: number | null;
  /** Whether north is the geographic one; the compass itself knows the magnetic one. */
  trueNorth: boolean;
}

export type PointingProblem = "denied" | "unavailable" | "failed";

/** Where the device is, for the magnetic declination. */
export interface PointingPlace {
  latitudeDeg: number;
  longitudeDeg: number;
  elevationM: number;
}

/** The plugin: `start(place)`, `stop()`, and the events `pointing` (`Pointing`) and `problem`. */
const PLUGIN = "SkyPointing";
const inApp = (): boolean =>
  (globalThis as { Capacitor?: { isPluginAvailable?: (plugin: string) => boolean } }).Capacitor?.isPluginAvailable?.(PLUGIN) === true;

interface OrientationEvents {
  requestPermission?: () => Promise<"granted" | "denied">;
}
const browserEvents = (): OrientationEvents | null =>
  globalThis.isSecureContext && navigator.maxTouchPoints > 0
    ? ((globalThis as { DeviceOrientationEvent?: OrientationEvents }).DeviceOrientationEvent ?? null)
    : null;

/** Whether it makes sense to offer it. A tablet without a compass still answers `unavailable`. */
export const canPoint = (): boolean => inApp() || browserEvents() !== null;

const RAD = Math.PI / 180;

/** The direction of the back of a device with these W3C orientation angles, `alpha` from north. */
export function backDirection(alpha: number, beta: number, gamma: number): { azimuthDeg: number; altitudeDeg: number } {
  const [sa, ca] = [Math.sin(alpha * RAD), Math.cos(alpha * RAD)];
  const [sb, cb] = [Math.sin(beta * RAD), Math.cos(beta * RAD)];
  const [sg, cg] = [Math.sin(gamma * RAD), Math.cos(gamma * RAD)];
  const east = -(ca * sg + sa * sb * cg);
  const north = -(sa * sg - ca * sb * cg);
  const up = -(cb * cg);
  return {
    azimuthDeg: ((Math.atan2(east, north) / RAD) % 360 + 360) % 360,
    altitudeDeg: Math.asin(Math.max(-1, Math.min(1, up))) / RAD,
  };
}

/** Blends directions as vectors, so that north and the zenith are no special places. */
export function smoother(weight = 0.25): (next: Pointing) => Pointing {
  let kept: [number, number, number] | null = null;
  return (next) => {
    const az = next.azimuthDeg * RAD;
    const alt = next.altitudeDeg * RAD;
    const now: [number, number, number] = [Math.cos(alt) * Math.sin(az), Math.cos(alt) * Math.cos(az), Math.sin(alt)];
    const last: [number, number, number] = kept ?? now;
    const mixed = now.map((v, i) => (last[i] as number) * (1 - weight) + v * weight) as [number, number, number];
    const length = Math.hypot(...mixed);
    // Opposite directions cancel out: start again.
    kept = length < 1e-3 ? now : (mixed.map((v) => v / length) as [number, number, number]);
    return {
      ...next,
      azimuthDeg: ((Math.atan2(kept[0], kept[1]) / RAD) % 360 + 360) % 360,
      altitudeDeg: Math.asin(Math.max(-1, Math.min(1, kept[2]))) / RAD,
    };
  };
}

interface OrientationReading {
  alpha: number | null;
  beta: number | null;
  gamma: number | null;
  absolute: boolean;
  webkitCompassHeading?: number;
  webkitCompassAccuracy?: number;
}

/**
 * Follow the device until the returned function is called. Call it from a tap: iOS asks for the
 * permission only then. `onproblem` ends it.
 */
export function followDevice(
  place: PointingPlace,
  onpointing: (pointing: Pointing) => void,
  onproblem: (problem: PointingProblem) => void,
): () => void {
  let stopped = false;
  let heard = false;
  let silence: ReturnType<typeof setTimeout> | undefined;
  const cleanups: (() => void)[] = [];
  const stop = () => {
    if (stopped) return;
    stopped = true;
    clearTimeout(silence);
    for (const clean of cleanups) clean();
  };
  const fail = (problem: PointingProblem) => {
    if (stopped) return;
    stop();
    onproblem(problem);
  };
  const waitForFirst = () => (silence = setTimeout(() => fail("unavailable"), 3000));

  if (inApp()) {
    cleanups.push(
      listenNative<Pointing>(PLUGIN, "pointing", (pointing) => {
        heard = true;
        clearTimeout(silence);
        if (!stopped) onpointing(pointing);
      }),
      listenNative<{ reason: PointingProblem }>(PLUGIN, "problem", ({ reason }) => fail(reason)),
      () => void native(PLUGIN, "stop").catch(() => {}),
    );
    // Answers when the user has answered the question for the permission.
    native<{ granted: boolean }>(PLUGIN, "start", place).then(
      ({ granted }) => {
        if (!granted) fail("denied");
        else if (!stopped && !heard) waitForFirst();
      },
      () => fail("failed"),
    );
    return stop;
  }

  const events = browserEvents();
  if (!events) {
    queueMicrotask(() => fail("unavailable"));
    return stop;
  }
  const listen = () => {
    if (stopped) return;
    waitForFirst();
    const receive = (event: Event) => {
      const { alpha, beta, gamma, absolute, webkitCompassHeading: heading, webkitCompassAccuracy: accuracy } =
        event as unknown as OrientationReading;
      if (beta === null || gamma === null) return;
      const compass = heading !== undefined && heading >= 0;
      // An angle from an arbitrary start is no compass.
      if (!compass && (!absolute || alpha === null)) return;
      if (compass && accuracy !== undefined && accuracy < 0) return;
      clearTimeout(silence);
      onpointing({
        ...backDirection(compass ? 360 - heading : (alpha as number), beta, gamma),
        accuracyDeg: compass ? (accuracy ?? null) : null,
        trueNorth: false,
      });
    };
    for (const type of ["deviceorientationabsolute", "deviceorientation"]) {
      addEventListener(type, receive);
      cleanups.push(() => removeEventListener(type, receive));
    }
  };
  if (events.requestPermission) {
    events.requestPermission().then(
      (answer) => (answer === "granted" ? listen() : fail("denied")),
      () => fail("denied"),
    );
  } else listen();
  return stop;
}
