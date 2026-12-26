// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// The atlas viewer with reactive state around it: view, selection, clock, mount and gestures.

import {
  createCelestiaAtlasViewer,
  equatorialToHorizontal,
  getSolarSystemObjects,
  horizontalToEquatorial,
  projectEquatorial,
  unprojectEquatorial,
  type DeepSkyCatalogueObject,
  type Observer,
  type SelectedTarget,
  type StarCatalogueObject,
  type ViewState,
  type WesternConstellationData,
} from "@acocalypso/celestia-atlas";
import { separationDeg, type Position } from "../targets/logic";
import { pixelCap, wantedFov } from "./logic";

export interface SkyInput {
  catalog: DeepSkyCatalogueObject[];
  stars: StarCatalogueObject[];
  constellations: WesternConstellationData;
  observer: Observer;
  /** Daemon minus this device, in milliseconds. */
  clockOffsetMs: number;
}

/** Where the map was and what was chosen when the screen was left. */
let left: { view: ViewState; selected: SelectedTarget | null } | null = null;

const MIN_FOV = 0.05;
const MAX_FOV = 130;

export function createSky(host: HTMLElement, input: SkyInput) {
  let observer = input.observer;
  let offset = input.clockOffsetMs;
  const live = () => Date.now() + offset;

  let view = $state.raw<ViewState>({ center: { raDeg: 0, decDeg: 0, frame: "ICRS" }, fovDeg: 60 });
  let width = $state(Math.max(1, host.clientWidth));
  let height = $state(Math.max(1, host.clientHeight));
  let time = $state(live());
  let preview = $state(false);
  let rate = $state(1);
  let selected = $state.raw<SelectedTarget | null>(null);
  let following = $state(false);
  let mount = $state.raw<Position | null>(null);
  let failure = $state("");
  /** Size of the camera's field, to zoom to a useful view. */
  let cameraDeg: number | null = null;
  let hidden = false;
  let suppressSelect = false;
  let onhold: ((position: Position) => void) | null = null;
  let onpan: (() => void) | null = null;

  const viewer = createCelestiaAtlasViewer({
    container: host,
    catalog: input.catalog,
    stars: input.stars,
    constellations: input.constellations,
    observer,
    utcMs: live(),
    devicePixelRatioCap: pixelCap(screen.width || host.clientWidth, screen.height || host.clientHeight),
    adaptiveClockRedraw: true,
    skySurveySource: null,
    onSelect: (target) => {
      if (suppressSelect) return;
      selected = target;
      // Where the finger was may be covered by the panel that opens now.
      viewer.setView({ center: target.coordinates, fovDeg: viewer.getView().fovDeg });
    },
    onViewChange: () => sync(),
    onError: (error) => (failure = error.message),
  });
  // The host element carries the name and the keys.
  host.querySelector("canvas")?.setAttribute("aria-hidden", "true");

  function sync(): void {
    view = viewer.getProjectionView();
    if (following && mount && separationDeg(view.center, mount) > Math.max(1e-3, view.fovDeg / 200)) {
      following = false;
      viewer.setMountFollow(false);
    }
  }

  if (left?.selected) viewer.select(left.selected);
  viewer.setView(
    left?.view ?? {
      center: horizontalToEquatorial({ azimuthDeg: 180, altitudeDeg: 45 }, observer, live()),
      fovDeg: 60,
    },
  );

  // The clock on the page, and the turn of the sky under the overlay.
  let frame: number | null = null;
  const tick = () => {
    time = viewer.getTime();
    view = viewer.getProjectionView();
  };
  const spin = () => {
    tick();
    frame = requestAnimationFrame(spin);
  };
  const timer = setInterval(() => {
    if (!hidden && frame === null) tick();
  }, 1000);
  function pace(): void {
    const fast = !hidden && Math.abs(rate) > 1;
    if (fast && frame === null) frame = requestAnimationFrame(spin);
    if (!fast && frame !== null) {
      cancelAnimationFrame(frame);
      frame = null;
    }
  }

  /** Change the clock and keep looking at the same part of the sky dome. */
  function setClock(ms: number, keepDirection = true): void {
    const at = viewer.getView();
    const direction = equatorialToHorizontal(at.center, observer, viewer.getTime());
    viewer.setTime(ms);
    if (keepDirection && !selected && !following) {
      viewer.setView({ center: horizontalToEquatorial(direction, observer, ms), fovDeg: at.fovDeg });
    }
    tick();
  }

  const sizes = new ResizeObserver(() => {
    width = Math.max(1, host.clientWidth);
    height = Math.max(1, host.clientHeight);
  });
  sizes.observe(host);

  const visibility = () => {
    hidden = document.hidden;
    if (hidden) viewer.pause();
    else {
      // The device may have slept; its clock is right, the one of the viewer is not.
      if (!preview) viewer.setTime(live());
      viewer.resume();
      tick();
    }
    pace();
  };
  document.addEventListener("visibilitychange", visibility);
  hidden = document.hidden;
  if (!hidden) viewer.resume();
  sync();

  // Press and hold, and the first move of a drag.
  let press: { id: number; x: number; y: number; timer: ReturnType<typeof setTimeout> } | null = null;
  const positionAt = (clientX: number, clientY: number): Position => {
    const box = host.getBoundingClientRect();
    const { raDeg, decDeg } = unprojectEquatorial(clientX - box.left, clientY - box.top, viewer.getProjectionView(), width, height);
    return { raDeg, decDeg };
  };
  const release = () => {
    if (press) clearTimeout(press.timer);
    press = null;
  };
  const down = (event: PointerEvent) => {
    release();
    suppressSelect = false;
    if (!event.isPrimary) return;
    const { clientX: x, clientY: y } = event;
    press = {
      id: event.pointerId,
      x,
      y,
      timer: setTimeout(() => {
        press = null;
        if (!onhold) return;
        suppressSelect = true;
        onhold(positionAt(x, y));
      }, 550),
    };
  };
  const moved = (event: PointerEvent) => {
    if (press?.id !== event.pointerId || Math.hypot(event.clientX - press.x, event.clientY - press.y) < 8) return;
    release();
    onpan?.();
  };
  const menu = (event: Event) => event.preventDefault();
  host.addEventListener("pointerdown", down, true);
  host.addEventListener("pointermove", moved, true);
  host.addEventListener("pointerup", release, true);
  host.addEventListener("pointercancel", release, true);
  host.addEventListener("contextmenu", menu);

  const clampFov = (fov: number) => Math.min(MAX_FOV, Math.max(MIN_FOV, fov));
  const zoom = (factor: number) => viewer.setView({ center: viewer.getView().center, fovDeg: clampFov(viewer.getView().fovDeg * factor) });
  function pan(dx: number, dy: number): void {
    const center = unprojectEquatorial(width / 2 + dx, height / 2 + dy, viewer.getProjectionView(), width, height);
    onpan?.();
    viewer.setView({ center, fovDeg: viewer.getView().fovDeg });
  }
  function lookAt(position: Position, fovDeg?: number): void {
    const now = viewer.getView();
    viewer.setView({ center: { raDeg: position.raDeg, decDeg: position.decDeg, frame: "J2000" }, fovDeg: clampFov(fovDeg ?? now.fovDeg) });
  }

  return {
    viewer,
    get view() {
      return view;
    },
    get width() {
      return width;
    },
    get height() {
      return height;
    },
    /** The shown time. */
    get time() {
      return time;
    },
    /** Whether the map shows another time than now. */
    get preview() {
      return preview;
    },
    get rate() {
      return rate;
    },
    get selected() {
      return selected;
    },
    get following() {
      return following;
    },
    get mount() {
      return mount;
    },
    get failure() {
      return failure;
    },
    live,
    lookAt,
    zoom,
    pan,
    setCamera(diagonalDeg: number | null): void {
      cameraDeg = diagonalDeg;
    },
    /** Select, centre and zoom to a useful field. */
    show(target: Parameters<typeof viewer.select>[0], sizeArcmin: number | null): void {
      suppressSelect = false;
      viewer.select(target);
      const now = viewer.getView();
      viewer.setView({ center: now.center, fovDeg: wantedFov(sizeArcmin, cameraDeg, now.fovDeg) ?? now.fovDeg });
    },
    clear(): void {
      selected = null;
      // An object without identity clears the ring on the map.
      suppressSelect = true;
      viewer.select({ name: "", coordinates: viewer.getView().center } as SelectedTarget);
      suppressSelect = false;
    },
    /** Pick the object at the middle of the map, for the keyboard. */
    pick(): void {
      const canvas = host.querySelector("canvas");
      const box = host.getBoundingClientRect();
      const at = { clientX: box.left + box.width / 2, clientY: box.top + box.height / 2, pointerId: 1, isPrimary: true, button: 0, cancelable: true };
      canvas?.dispatchEvent(new PointerEvent("pointerdown", at));
      canvas?.dispatchEvent(new PointerEvent("pointerup", at));
    },
    /** Look at a direction of the horizon. */
    look(azimuthDeg: number, altitudeDeg: number, fovDeg?: number): void {
      viewer.setView({
        center: horizontalToEquatorial({ azimuthDeg, altitudeDeg }, observer, viewer.getTime()),
        fovDeg: clampFov(fovDeg ?? viewer.getView().fovDeg),
      });
    },
    horizontal: (position: Position, ms = viewer.getTime()) =>
      equatorialToHorizontal({ raDeg: position.raDeg, decDeg: position.decDeg, frame: "J2000" }, observer, ms),
    /** Pixels of a position on the map; `null` behind the viewer. */
    project: (position: Position) =>
      projectEquatorial({ raDeg: position.raDeg, decDeg: position.decDeg, frame: "J2000" }, view, width, height),
    /** A position moved on the screen by degrees to the right and up. */
    shifted(position: Position, right: number, up: number): Position {
      const around = { ...view, center: { ...position, frame: "J2000" as const }, fovDeg: Math.max(1, Math.hypot(right, up) * 4) };
      const pixel = unprojectEquatorial(501, 500, around, 1000, 1000);
      const perDegree = 1 / Math.max(1e-9, separationDeg(position, pixel));
      const { raDeg, decDeg } = unprojectEquatorial(500 + right * perDegree, 500 - up * perDegree, around, 1000, 1000);
      return { raDeg, decDeg };
    },
    /** Angle to the Sun now, not at the shown time. */
    sunDistance(position: Position): number | null {
      const sun = getSolarSystemObjects(live(), observer).find((body) => body.id === "solar-system:sun");
      return sun ? separationDeg(sun, position) : null;
    },
    setPlace(next: Observer, clockOffsetMs: number): void {
      observer = next;
      offset = clockOffsetMs;
      viewer.setObserver(next);
      if (!preview) viewer.setTime(live());
      tick();
    },
    setMount(position: Position | null, stale: boolean): void {
      mount = position;
      viewer.setMountPosition(
        position && {
          coordinates: { raDeg: position.raDeg, decDeg: position.decDeg, frame: "J2000" },
          connected: true,
          stale,
          timestampUtcMs: live(),
        },
      );
      if (!position && following) {
        following = false;
        viewer.setMountFollow(false);
      }
    },
    follow(on: boolean): void {
      following = on && mount !== null;
      viewer.setMountFollow(following);
      sync();
    },
    showTime(ms: number): void {
      preview = true;
      setClock(ms);
    },
    setRate(next: number): void {
      rate = next;
      preview = true;
      viewer.setTimeRate(next);
      pace();
      tick();
    },
    backToNow(): void {
      preview = false;
      rate = 1;
      viewer.setTimeRate(1);
      setClock(live());
      pace();
    },
    set onhold(handler: ((position: Position) => void) | null) {
      onhold = handler;
    },
    set onpan(handler: (() => void) | null) {
      onpan = handler;
    },
    destroy(): void {
      left = { view: viewer.getView(), selected };
      clearInterval(timer);
      if (frame !== null) cancelAnimationFrame(frame);
      release();
      sizes.disconnect();
      document.removeEventListener("visibilitychange", visibility);
      host.removeEventListener("pointerdown", down, true);
      host.removeEventListener("pointermove", moved, true);
      host.removeEventListener("pointerup", release, true);
      host.removeEventListener("pointercancel", release, true);
      host.removeEventListener("contextmenu", menu);
      viewer.destroy();
    },
  };
}

export type Sky = ReturnType<typeof createSky>;
