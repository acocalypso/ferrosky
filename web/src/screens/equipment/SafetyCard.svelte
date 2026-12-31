<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  import { t } from "$core/i18n.svelte";
  import { Badge, Card } from "$ui";
  import DeviceName from "./DeviceName.svelte";
  import type { SafetyState } from "./live.svelte";
  import DeviceSettings from "./DeviceSettings.svelte";

  let { state: device }: { state: SafetyState } = $props();
  const safe = $derived(device.status?.safe);
</script>

<Card title={t("equipment.kind.safetyMonitor")}>
  <DeviceName kind="safetyMonitor" device={device.device} />
  <p>
    <Badge
      label={t(safe === true ? "equipment.safe" : safe === false ? "equipment.unsafe" : "equipment.safetyUnknown")}
      tone={safe === true ? "success" : safe === false ? "danger" : "warning"}
    />
  </p>
  <DeviceSettings kind="safetyMonitor" />
</Card>
