<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import { icons, type IconName } from "./icons";

  interface Props {
    name: IconName;
    /** Pixels. Defaults to the theme's control icon size. */
    size?: number;
    /** Gives the icon an accessible name; without it the icon is decoration. */
    label?: string;
  }
  let { name, size, label }: Props = $props();
</script>

<svg
  viewBox="0 0 24 24"
  style:width={size ? `${size}px` : "var(--control-icon)"}
  style:height={size ? `${size}px` : "var(--control-icon)"}
  role={label ? "img" : undefined}
  aria-label={label}
  aria-hidden={label ? undefined : "true"}
  focusable="false"
  data-icon={name}
>
  <path d={icons[name]} />
</svg>

<style>
  svg {
    flex: none;
    fill: none;
    stroke: currentColor;
    stroke-width: 2;
    stroke-linecap: round;
    stroke-linejoin: round;
  }
</style>
