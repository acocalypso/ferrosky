// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// The framing on the map: where it is, how it is turned, and the sequence target it belongs to.

import { ApiProblem, api, unwrap, type Schemas } from "$core/api";
import { formatDec, formatRa } from "$core/format";
import { t } from "$core/i18n.svelte";
import { resource } from "$core/resource.svelte";
import { separationDeg, type Position } from "../targets/logic";
import { findNode, mosaicSize, readTarget, retarget, type FieldSize } from "./logic";
import type { AtlasSettings } from "./settings.svelte";
import type { Sky } from "./sky.svelte";

/** A target block of the loaded sequence that is edited on the map. */
export interface Editing {
  nodeId: string;
  name: string;
  revision: string;
  original: Position | null;
  originalRotation: number;
}

export type WriteBack = "saved" | "conflict" | "gone" | "offline" | "failed";

async function sequence(signal?: AbortSignal): Promise<{ root: Schemas["Node"]; revision: string }> {
  const answer = await api.GET("/sequencer/tree", signal ? { signal } : {});
  const document = await unwrap(Promise.resolve(answer));
  return { root: document.root, revision: answer.response.headers.get("etag") ?? "" };
}

export function createFrame(sky: () => Sky | null, settings: AtlasSettings) {
  const camera = resource((signal) => unwrap(api.POST("/framing/fov", { body: {}, signal })), {
    topics: ["device.connected", "device.disconnected", "device.faulted", "profile.activated", "settings.changed"],
  });
  let second = $state.raw<Schemas["Field"] | null>(null);
  $effect(() => {
    const train = { ...settings.second };
    if (!settings.showSecond) return void (second = null);
    const controller = new AbortController();
    const wait = setTimeout(() => {
      unwrap(api.POST("/framing/fov", { body: { train }, signal: controller.signal })).then(
        (field) => (second = field),
        () => !controller.signal.aborted && (second = null),
      );
    }, 250);
    return () => (clearTimeout(wait), controller.abort());
  });
  // Without a camera there is no field; an error of another kind keeps the last one.
  const cameraField = $derived(camera.error && camera.error.status === 400 ? null : (camera.data ?? null));

  let source = $state<"object" | "view">("object");
  /** The place chosen by moving the frame; `null` is on the source. */
  let placed = $state.raw<Position | null>(null);
  /** While moving: the place before. */
  let before = $state.raw<{ placed: Position | null; rotation: number } | null>(null);
  let typedName = $state("");
  let editing = $state.raw<Editing | null>(null);

  const selected = $derived(sky()?.selected ?? null);
  const effective = $derived(source === "object" && (selected || placed) ? "object" : "view");
  const origin = $derived<Position | null>(
    editing
      ? editing.original
      : source === "object" && selected
        ? { raDeg: selected.coordinates.raDeg, decDeg: selected.coordinates.decDeg }
        : null,
  );
  const center = $derived.by<Position | null>(() => {
    if (placed) return placed;
    if (source === "object" && origin) return origin;
    const view = sky()?.view.center;
    return view ? { raDeg: view.raDeg, decDeg: view.decDeg } : null;
  });
  const name = $derived(
    typedName.trim() ||
      (editing?.name ??
        (source === "object" && selected ? selected.name || selected.displayName : "")) ||
      (center ? `${formatRa(center.raDeg)} ${formatDec(center.decDeg)}` : ""),
  );
  const mosaic = $derived({ columns: settings.columns, rows: settings.rows, overlap: settings.overlapPercent / 100 });
  const field = $derived<FieldSize | null>(cameraField ?? second);

  function reset(): void {
    placed = null;
    before = null;
    typedName = "";
  }

  return {
    get camera() {
      return cameraField;
    },
    get second() {
      return second;
    },
    /** The field that the mosaic and the size of a step refer to. */
    get field() {
      return field;
    },
    get source() {
      return effective;
    },
    get center() {
      return center;
    },
    get origin() {
      return origin;
    },
    /** How far the frame was moved off its object, in arcminutes. */
    get offsetArcmin() {
      return center && origin && placed ? separationDeg(center, origin) * 60 : 0;
    },
    get name() {
      return name;
    },
    get typedName() {
      return typedName;
    },
    set typedName(value: string) {
      typedName = value;
    },
    get moving() {
      return before !== null;
    },
    get editing() {
      return editing;
    },
    get mosaic() {
      return mosaic;
    },
    get isMosaic() {
      return mosaic.columns * mosaic.rows > 1;
    },
    /** The object the frame is on is a catalogue object without a shift. */
    get onObject() {
      return effective === "object" && !placed && !editing;
    },
    setSource(next: "object" | "view"): void {
      source = next;
      reset();
    },
    /** Another object was chosen. */
    follow(): void {
      if (editing) return;
      source = "object";
      reset();
    },
    startMoving(): void {
      before = { placed, rotation: settings.rotation };
      placed = center;
    },
    place(position: Position): void {
      placed = position;
    },
    /** Move by a part of the field: 1/50 of its short side, or 1/5. */
    nudge(right: number, up: number): void {
      const at = center;
      const here = sky();
      if (!at || !here) return;
      const size = field ? Math.min(field.widthDeg, field.heightDeg) : here.view.fovDeg / 3;
      const step = size / (settings.coarse ? 5 : 50);
      placed = here.shifted(at, right * step, up * step);
    },
    toOrigin(): void {
      placed = origin;
    },
    apply(): void {
      if (!editing && placed && origin && separationDeg(placed, origin) < 1e-6) placed = null;
      before = null;
    },
    restore(): void {
      if (!before) return;
      placed = before.placed;
      settings.rotation = before.rotation;
      before = null;
    },
    /** Look at the whole frame. */
    fit(): void {
      const here = sky();
      if (!here || !center) return;
      const size = field ? mosaicSize(field, mosaic) : { widthDeg: 1, heightDeg: 1 };
      here.lookAt(center, Math.min(100, Math.hypot(size.widthDeg, size.heightDeg) * 1.6));
    },

    /** Load a target block of the sequence. `null` when it is there; else why it cannot be edited. */
    async edit(nodeId: string, signal: AbortSignal): Promise<"gone" | "noCoordinates" | null> {
      const { root, revision } = await sequence(signal);
      const node = findNode(root, nodeId);
      const target = node && readTarget(node);
      if (!target) return "gone";
      if (!target.position) return "noCoordinates";
      sky()?.clear();
      reset();
      source = "object";
      editing = {
        nodeId,
        name: target.name || t("atlas.sequence.unnamed"),
        revision,
        original: target.position,
        originalRotation: target.rotationDeg ?? 0,
      };
      settings.rotation = target.rotationDeg ?? 0;
      placed = target.position;
      return null;
    },
    /** Back to what the sequence says. */
    revert(): void {
      if (!editing) return;
      placed = editing.original;
      settings.rotation = editing.originalRotation;
    },
    stopEditing(): void {
      editing = null;
      reset();
    },
    /** Write the frame into the sequence; never over a change made meanwhile. */
    async writeBack(): Promise<WriteBack> {
      if (!editing || !center) return "failed";
      const { nodeId, revision, originalRotation, original } = editing;
      const position = center;
      const rotation = settings.rotation;
      try {
        const now = await sequence();
        const node = findNode(now.root, nodeId);
        if (!node || !readTarget(node)) return "gone";
        if (now.revision !== revision) return "conflict";
        // An unchanged zero must not turn a plain centring into one that rotates.
        const angle = readTarget(node)?.rotationDeg === null && rotation === originalRotation ? null : rotation;
        await unwrap(
          api.PUT("/sequencer/nodes/{id}", {
            params: { path: { id: nodeId }, header: { "If-Match": revision } },
            body: retarget(node, { ...position, name: typedName.trim() || editing.name }, angle),
          }),
        );
        const saved = await sequence();
        editing = { ...editing, name: typedName.trim() || editing.name, revision: saved.revision, original: position ?? original, originalRotation: rotation };
        typedName = "";
        return "saved";
      } catch (error) {
        if (!(error instanceof ApiProblem)) throw error;
        return error.status === 412 ? "conflict" : error.status === 404 ? "gone" : error.status === 0 ? "offline" : "failed";
      }
    },
  };
}

export type Frame = ReturnType<typeof createFrame>;
