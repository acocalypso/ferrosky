// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// Hold-to-move of the mount. This moves real hardware: a stop is sent after the last start or
// repeat and nothing follows it, and every failure ends the hold.

import type { Direction } from "$ui";

export const REPEAT_MS = 500;

export interface JogDeps {
  /** `mount.jog` on the shared socket; rate 0 stops. Sends in call order. */
  send(direction: Direction, rateDegS: number): Promise<void>;
  /** The daemon refused the move, or it did not reach the daemon. The hold has ended. */
  refused(error: unknown): void;
  /** A stop could not be delivered: stop over another path. */
  stopLost(): void;
}

export class Jogger {
  #held: { direction: Direction; timer: ReturnType<typeof setInterval> | undefined } | null = null;
  /** Bumped by every stop, so answers to an earlier hold are ignored. */
  #generation = 0;

  constructor(private readonly deps: JogDeps) {}

  get held(): Direction | null {
    return this.#held?.direction ?? null;
  }

  start(direction: Direction, rateDegS: number): void {
    this.stop();
    if (!(rateDegS > 0)) return;
    const generation = this.#generation;
    const held: { direction: Direction; timer: ReturnType<typeof setInterval> | undefined } = {
      direction,
      timer: undefined,
    };
    this.#held = held;
    const move = () => {
      // Never after a stop, even if a timer is already due.
      if (generation !== this.#generation) return;
      this.deps.send(direction, rateDegS).catch((error: unknown) => {
        if (generation !== this.#generation) return;
        this.stop();
        this.deps.refused(error);
      });
    };
    held.timer = setInterval(move, REPEAT_MS);
    move();
  }

  /** Sends rate 0 for the held direction; does nothing when idle. */
  stop(): void {
    const held = this.#held;
    if (!held) return;
    this.#held = null;
    this.#generation += 1;
    clearInterval(held.timer);
    this.deps.send(held.direction, 0).catch(() => this.deps.stopLost());
  }
}
