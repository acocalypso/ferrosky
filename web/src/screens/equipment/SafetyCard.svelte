<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import { t } from "$core/i18n.svelte";
  import { Badge, Card } from "$ui";
  import type { SafetyState } from "./live.svelte";

  let { state: device }: { state: SafetyState } = $props();
  const safe = $derived(device.status?.safe);
</script>

<Card title={t("equipment.kind.safetyMonitor")}>
  <p class="name">{device.device?.displayName}</p>
  <p>
    <Badge
      label={t(safe === true ? "equipment.safe" : safe === false ? "equipment.unsafe" : "equipment.safetyUnknown")}
      tone={safe === true ? "success" : safe === false ? "danger" : "warning"}
    />
  </p>
</Card>

<style>
  .name {
    color: var(--color-ink-muted);
    overflow-wrap: anywhere;
  }
</style>
