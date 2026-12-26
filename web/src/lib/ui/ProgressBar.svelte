<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import { uid } from "./id";

  interface Props {
    label: string;
    /** `null` or absent: the progress is unknown. */
    value?: number | null;
    max?: number;
    /** Text for the current progress, for example "12 of 40". */
    valueText?: string;
  }
  let { label, value = null, max = 1, valueText }: Props = $props();
  const id = uid("progress");
  const fraction = $derived(
    value === null || max <= 0 ? null : Math.min(1, Math.max(0, value / max)),
  );
</script>

<div class="progress">
  <div class="head">
    <span {id}>{label}</span>
    {#if valueText}<span class="tabular">{valueText}</span>{/if}
  </div>
  <div
    class="track"
    role="progressbar"
    aria-labelledby={id}
    aria-valuemin="0"
    aria-valuemax={max}
    aria-valuenow={fraction === null ? undefined : fraction * max}
    aria-valuetext={valueText}
  >
    <div
      class={["bar", fraction === null && "unknown"]}
      style:width={fraction === null ? undefined : `${fraction * 100}%`}
    ></div>
  </div>
</div>

<style>
  .progress {
    display: flex;
    flex-direction: column;
    gap: var(--space-1);
    min-width: 0;
  }

  .head {
    display: flex;
    flex-wrap: wrap;
    justify-content: space-between;
    gap: var(--space-inline);
    overflow-wrap: anywhere;
  }

  .track {
    height: 12px;
    padding: 2px;
    border: var(--stroke-line) solid var(--color-line);
    border-radius: var(--radius-pill);
    overflow: hidden;
  }

  .bar {
    height: 100%;
    border-radius: var(--radius-pill);
    background: var(--color-accent);
  }

  .unknown {
    width: 30%;
    animation: slide 1.4s ease-in-out infinite alternate;
  }

  @keyframes slide {
    to {
      transform: translateX(233%);
    }
  }

  @media (forced-colors: active) {
    .bar {
      background: Highlight;
    }
  }
</style>
