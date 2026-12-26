<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import type { Snippet } from "svelte";
  import type { HTMLButtonAttributes } from "svelte/elements";
  import Icon from "./Icon.svelte";
  import type { IconName } from "./icons";
  import Reason from "./Reason.svelte";
  import { uid } from "./id";
  import type { ButtonVariant } from "./types";

  interface Props extends Omit<HTMLButtonAttributes, "disabled" | "children" | "onclick"> {
    variant?: ButtonVariant;
    icon?: IconName;
    /** Shows a spinner and ignores presses. */
    busy?: boolean;
    disabled?: boolean;
    /** Makes the button unavailable and says why. */
    disabledReason?: string;
    /** Shows the reason below the button instead of on demand: for the main action of a page. */
    explain?: boolean;
    /** Stretch to the container width. */
    block?: boolean;
    onclick?: (event: MouseEvent) => void;
    children: Snippet;
  }
  let {
    variant = "secondary",
    icon,
    busy = false,
    disabled = false,
    disabledReason,
    explain = false,
    block = false,
    onclick,
    type = "button",
    children,
    class: extra,
    ...rest
  }: Props = $props();

  const reasonId = uid("reason");
  let element: HTMLButtonElement | undefined = $state();
  let open = $state(false);
  const blocked = $derived(disabled || Boolean(disabledReason));

  function click(event: MouseEvent) {
    if (blocked || busy) {
      event.preventDefault();
      if (disabledReason && !explain) open = true;
      return;
    }
    onclick?.(event);
  }
</script>

<button
  {...rest}
  bind:this={element}
  {type}
  class={["fs-btn", `fs-${variant}`, block && "block", extra]}
  aria-disabled={blocked || busy ? "true" : undefined}
  aria-busy={busy ? "true" : undefined}
  aria-describedby={disabledReason ? reasonId : rest["aria-describedby"]}
  onclick={click}
  onfocus={(event) => {
    if (disabledReason && !explain && event.currentTarget.matches(":focus-visible")) open = true;
  }}
  onblur={() => (open = false)}
  onpointerenter={(event) => {
    if (disabledReason && !explain && event.pointerType === "mouse") open = true;
  }}
  onpointerleave={(event) => {
    if (event.pointerType === "mouse") open = false;
  }}
  onkeydown={(event) => {
    if (event.key === "Escape" && open) {
      open = false;
      event.preventDefault();
      event.stopPropagation();
    }
  }}
>
  {#if busy}<span class="fs-spinner" aria-hidden="true"></span>
  {:else if icon}<Icon name={icon} />{/if}
  <span>{@render children()}</span>
</button>
{#if disabledReason && explain}<p id={reasonId} class="why">{disabledReason}</p>
{:else if disabledReason}<Reason id={reasonId} text={disabledReason} anchor={element} bind:open />{/if}

<style>
  .why {
    flex: 1 1 100%;
    margin-top: var(--space-1);
    color: var(--color-warning);
    overflow-wrap: anywhere;
  }

  .block {
    display: flex;
    width: 100%;
  }
</style>
