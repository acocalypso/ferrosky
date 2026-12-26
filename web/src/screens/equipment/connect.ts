// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// "Connect all" one device after the other, so that a failure never hides the rest.

import { CONNECT_ORDER, type Kind } from "./kinds";

export interface SlotChoice {
  kind: Kind;
  deviceId: string | null | undefined;
  connected: boolean;
}

export interface SlotResult {
  kind: Kind;
  /** `null` when it connected. */
  error: unknown;
}

/** The slots that "connect all" tries, in dependency order. */
export function pending(slots: readonly SlotChoice[]): SlotChoice[] {
  return CONNECT_ORDER.flatMap((kind) => slots.filter((s) => s.kind === kind && s.deviceId && !s.connected));
}

export async function connectAll(
  slots: readonly SlotChoice[],
  connect: (slot: SlotChoice) => Promise<void>,
  progress: (result: SlotResult | null, kind: Kind) => void,
  cancelled: () => boolean = () => false,
): Promise<SlotResult[]> {
  const results: SlotResult[] = [];
  for (const slot of pending(slots)) {
    if (cancelled()) break;
    progress(null, slot.kind);
    let result: SlotResult;
    try {
      await connect(slot);
      result = { kind: slot.kind, error: null };
    } catch (error) {
      result = { kind: slot.kind, error };
    }
    results.push(result);
    progress(result, slot.kind);
  }
  return results;
}
