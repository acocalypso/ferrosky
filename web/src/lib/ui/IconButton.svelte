<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import Icon from "./Icon.svelte";
  import type { IconName } from "./icons";
  import Reason from "./Reason.svelte";
  import { uid } from "./id";
  import type { ButtonVariant } from "./types";

  interface Props {
    icon: IconName;
    /** Accessible name and tooltip. */
    label: string;
    variant?: ButtonVariant;
    busy?: boolean;
    disabled?: boolean;
    disabledReason?: string;
    /** Makes it a toggle button. */
    pressed?: boolean;
    onclick?: (event: MouseEvent) => void;
  }
  let {
    icon,
    label,
    variant = "secondary",
    busy = false,
    disabled = false,
    disabledReason,
    pressed,
    onclick,
  }: Props = $props();

  const reasonId = uid("reason");
  let element: HTMLButtonElement | undefined = $state();
  let open = $state(false);
  const blocked = $derived(disabled || Boolean(disabledReason));
</script>

<button
  bind:this={element}
  type="button"
  class={["fs-btn", `fs-${variant}`, "square", pressed && "pressed"]}
  aria-label={label}
  title={disabledReason ? undefined : label}
  aria-pressed={pressed}
  aria-disabled={blocked || busy ? "true" : undefined}
  aria-busy={busy ? "true" : undefined}
  aria-describedby={disabledReason ? reasonId : undefined}
  onclick={(event) => {
    if (blocked || busy) {
      if (disabledReason) open = true;
      return;
    }
    onclick?.(event);
  }}
  onfocus={(event) => {
    if (disabledReason && event.currentTarget.matches(":focus-visible")) open = true;
  }}
  onblur={() => (open = false)}
  onkeydown={(event) => {
    if (event.key === "Escape" && open) {
      open = false;
      event.preventDefault();
      event.stopPropagation();
    }
  }}
>
  {#if busy}<span class="fs-spinner" aria-hidden="true"></span>{:else}<Icon name={icon} />{/if}
</button>
{#if disabledReason}<Reason id={reasonId} text={disabledReason} anchor={element} bind:open />{/if}

<style>
  .square {
    width: var(--control-height);
    padding: 0;
    flex: none;
  }

  .pressed {
    border: var(--stroke-focus) solid var(--color-accent);
    background: var(--color-selection);
    color: var(--color-on-selection);
  }
</style>
