<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  const product = "Ferrosky";
</script>

<!-- The mark of assets/icons/svg/ferrosky-master.svg, and of ferrosky-night-mode.svg at night. -->
<div aria-hidden="true">
  <svg width="36" height="36" viewBox="0 0 1024 1024">
    <rect class="ground" width="1024" height="1024" rx="224" />
    <path
      class="ring"
      d="M 916.55 479.37 C 920.69 653.87 809.01 817.35 640.99 882.75 C 472.97 948.15 287.73 900.23 183.95 764.52 C 80.16 628.80 81.98 436.90 188.45 291.01 C 294.91 145.13 481.23 79.23 648.16 128.42 L 642.54 275.45 C 535.29 225.46 400.28 258.11 316.93 354.19 C 233.58 450.26 223.95 584.34 293.70 677.55 C 363.45 770.76 494.13 798.43 608.86 744.30 C 723.59 690.16 792.01 568.53 773.88 450.96 Z"
    />
    <path
      class="star"
      d="M 466 370 H 542 Q 551 462 626 476 V 552 Q 551 566 542 658 H 466 Q 457 566 382 552 V 476 Q 457 462 466 370 Z"
    />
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

  .ground {
    fill: #0b1020;
  }

  .ring {
    fill: #d47739;
  }

  .star {
    fill: #dce8ff;
  }

  :global([data-theme="night"]) .ground {
    fill: #000;
  }

  :global([data-theme="night"]) .ring {
    fill: #800000;
  }

  :global([data-theme="night"]) .star {
    fill: #a00000;
  }
</style>
