<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /*
   * Press and hold to move a mount. Every path that can end a press calls onstop, and the
   * Hold class guarantees exactly one onstop per onstart.
   */
  import type { Snippet } from "svelte";
  import { onDestroy, untrack } from "svelte";
  import { Hold, type HoldSource } from "./hold";
  import Icon from "./Icon.svelte";
  import type { IconName } from "./icons";
  import { uid } from "./id";
  import type { Direction, DirectionLabels } from "./types";

  interface Props {
    /** Accessible name of the pad. */
    label: string;
    /** Accessible names of the four buttons. */
    labels: DirectionLabels;
    /** Short visible letters, for example N, S, E (German: O), W. */
    marks: DirectionLabels;
    disabled?: boolean;
    disabledReason?: string;
    onstart: (direction: Direction) => void;
    onstop: () => void;
    /** Middle cell, for example a stop button. */
    center?: Snippet;
  }
  let {
    label,
    labels,
    marks,
    disabled = false,
    disabledReason,
    onstart,
    onstop,
    center,
  }: Props = $props();

  const id = uid("dpad");
  const blocked = $derived(disabled || Boolean(disabledReason));
  let active = $state<Direction | null>(null);

  const hold = new Hold(
    (direction) => onstart(direction),
    () => onstop(),
    (direction) => (active = direction),
  );

  // North up and East left, as on a sky chart and in the desktop app.
  const pads: ReadonlyArray<{ direction: Direction; icon: IconName }> = [
    { direction: "north", icon: "chevron-up" },
    { direction: "east", icon: "chevron-left" },
    { direction: "west", icon: "chevron-right" },
    { direction: "south", icon: "chevron-down" },
  ];
  const arrows: Record<string, Direction> = {
    ArrowUp: "north",
    ArrowDown: "south",
    ArrowLeft: "east",
    ArrowRight: "west",
  };

  $effect(() => {
    if (blocked) untrack(() => hold.stop());
  });

  $effect(() => {
    const stop = () => hold.stop();
    const hidden = () => {
      if (document.hidden) hold.stop();
    };
    // Backstop for releases the button itself never sees.
    const pointer = (event: PointerEvent) =>
      hold.release({ kind: "pointer", id: event.pointerId });
    const keyup = (event: KeyboardEvent) => hold.release({ kind: "key", key: event.key });
    window.addEventListener("blur", stop);
    window.addEventListener("pagehide", stop);
    window.addEventListener("pointerup", pointer, true);
    window.addEventListener("pointercancel", pointer, true);
    window.addEventListener("keyup", keyup, true);
    document.addEventListener("visibilitychange", hidden);
    return () => {
      window.removeEventListener("blur", stop);
      window.removeEventListener("pagehide", stop);
      window.removeEventListener("pointerup", pointer, true);
      window.removeEventListener("pointercancel", pointer, true);
      window.removeEventListener("keyup", keyup, true);
      document.removeEventListener("visibilitychange", hidden);
    };
  });

  onDestroy(() => hold.stop());

  function press(direction: Direction, source: HoldSource) {
    if (!blocked && !document.hidden) hold.press(direction, source);
  }

  function pointerdown(event: PointerEvent & { currentTarget: HTMLButtonElement }, to: Direction) {
    // No text selection, no synthetic mouse events, no scroll from this press.
    event.preventDefault();
    if (event.button !== 0 || blocked || hold.direction) return;
    const button = event.currentTarget;
    button.focus({ preventScroll: true });
    try {
      button.setPointerCapture(event.pointerId);
    } catch {
      // The window listeners still see the release.
    }
    press(to, { kind: "pointer", id: event.pointerId });
  }

  function keydown(event: KeyboardEvent, own: Direction) {
    if (event.key === "Escape") {
      hold.stop();
      return;
    }
    if (event.ctrlKey || event.metaKey || event.altKey) return;
    const to = event.key === " " || event.key === "Enter" ? own : arrows[event.key];
    if (!to) return;
    // Also suppresses the click a button would fire and page scrolling.
    event.preventDefault();
    if (!event.repeat) press(to, { kind: "key", key: event.key });
  }
</script>

<div class="wrap">
  <div class="pad" role="group" aria-label={label}>
    {#each pads as pad (pad.direction)}
      <button
        type="button"
        class={pad.direction}
        aria-label={labels[pad.direction]}
        aria-pressed={active === pad.direction}
        aria-disabled={blocked ? "true" : undefined}
        aria-describedby={disabledReason ? id : undefined}
        onpointerdown={(event) => pointerdown(event, pad.direction)}
        onpointerup={(event) => hold.release({ kind: "pointer", id: event.pointerId })}
        onpointercancel={(event) => hold.release({ kind: "pointer", id: event.pointerId })}
        onlostpointercapture={(event) => hold.release({ kind: "pointer", id: event.pointerId })}
        onkeydown={(event) => keydown(event, pad.direction)}
        onblur={() => hold.stop()}
        oncontextmenu={(event) => event.preventDefault()}
        onselectstart={(event) => event.preventDefault()}
      >
        <Icon name={pad.icon} />
        <span aria-hidden="true">{marks[pad.direction]}</span>
      </button>
    {/each}
    {#if center}<div class="center">{@render center()}</div>{/if}
  </div>
  {#if disabledReason}<p class="reason" {id}>{disabledReason}</p>{/if}
</div>

<style>
  .wrap {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: var(--space-2);
  }

  .pad {
    display: grid;
    grid-template-columns: repeat(3, var(--dpad-cell));
    grid-template-rows: repeat(3, var(--dpad-cell));
    grid-template-areas:
      ". north ."
      "east center west"
      ". south .";
    gap: var(--space-2);
    touch-action: none;
    user-select: none;
    -webkit-user-select: none;
    -webkit-touch-callout: none;
  }

  button {
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    border: var(--stroke-emphasis) solid var(--color-line);
    border-radius: var(--radius-control);
    background: var(--color-raised);
    font-weight: var(--weight-strong);
    cursor: pointer;
    touch-action: none;
    user-select: none;
    -webkit-user-select: none;
    -webkit-touch-callout: none;
  }

  .north {
    grid-area: north;
  }

  .south {
    grid-area: south;
  }

  .east {
    grid-area: east;
  }

  .west {
    grid-area: west;
  }

  .center {
    grid-area: center;
    display: flex;
    align-items: center;
    justify-content: center;
  }

  [aria-pressed="true"] {
    border: 6px double var(--color-accent);
    background: var(--color-selection);
    color: var(--color-on-selection);
  }

  [aria-disabled="true"] {
    border: var(--stroke-line) dashed var(--color-disabled-line);
    background: transparent;
    color: var(--color-disabled-ink);
    cursor: not-allowed;
  }

  .reason {
    max-width: 20rem;
    color: var(--color-ink-muted);
    text-align: center;
  }

  @media (forced-colors: active) {
    [aria-pressed="true"] {
      border-color: Highlight;
    }
  }
</style>
