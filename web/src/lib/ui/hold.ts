// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

/*
 * Press-and-hold state of the direction pad. It drives a telescope mount, so the invariant is:
 * every onstart is followed by exactly one onstop, and only one direction runs at a time.
 */

import type { Direction } from "./types";

export type HoldSource = { kind: "pointer"; id: number } | { kind: "key"; key: string };

export class Hold {
  #active: { direction: Direction; source: HoldSource } | null = null;

  constructor(
    private readonly start: (direction: Direction) => void,
    private readonly end: () => void,
    private readonly changed: (direction: Direction | null) => void,
  ) {}

  get direction(): Direction | null {
    return this.#active?.direction ?? null;
  }

  /** Starts a direction unless one is already held. */
  press(direction: Direction, source: HoldSource): boolean {
    if (this.#active) return false;
    // Recorded before the callback runs, so a throwing onstart can still be stopped.
    this.#active = { direction, source };
    this.changed(direction);
    this.start(direction);
    return true;
  }

  /** Stops only when `source` is the one that started. */
  release(source: HoldSource): void {
    const held = this.#active?.source;
    if (!held) return;
    const same =
      held.kind === "pointer"
        ? source.kind === "pointer" && source.id === held.id
        : source.kind === "key" && source.key === held.key;
    if (same) this.stop();
  }

  /** Stops whatever is held; does nothing when idle. */
  stop(): void {
    if (!this.#active) return;
    this.#active = null;
    this.changed(null);
    this.end();
  }
}
