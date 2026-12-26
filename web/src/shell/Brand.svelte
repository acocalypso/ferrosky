<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  const product = "Ferrosky";
</script>

<div aria-hidden="true">
  <svg width="32" height="32" viewBox="0 0 36 36" fill="none" stroke="currentColor" stroke-width="2">
    <path d="M25 6a14 14 0 1 0 6 8" stroke-linecap="round" />
    <path d="M18 7q1 10 10 11-9 1-10 11-1-10-10-11 9-1 10-11" fill="currentColor" stroke="none" />
    <circle cx="30" cy="7" r="2" fill="currentColor" />
  </svg>
  {product}
</div>

<style>
  div {
    display: flex;
    align-items: center;
    gap: var(--space-2);
    font-size: var(--text-title);
    font-weight: 700;
    letter-spacing: -0.035em;
  }

  svg {
    color: var(--color-accent);
  }
</style>
