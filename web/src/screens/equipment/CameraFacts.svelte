<!-- SPDX-License-Identifier: MPL-2.0 -->
<!-- Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors -->
<script lang="ts">
  /* The data sheet of the sensor and what the camera is set to now. */
  import type { Schemas } from "$core/api";
  import { formatNumber } from "$core/format";
  import { t } from "$core/i18n.svelte";

  interface Props {
    caps: Schemas["CameraCapabilitiesDto"];
    status: Schemas["CameraStatusDto"];
  }
  let { caps, status }: Props = $props();

  function seconds(value: number): string {
    const [number, unit] =
      value >= 120
        ? [value / 60, "min"]
        : value >= 1 || value <= 0
          ? [value, "s"]
          : value >= 1e-3
            ? [value * 1e3, "ms"]
            : [value * 1e6, "µs"];
    return `${formatNumber(number, Math.abs(number - Math.round(number)) > 0.05 ? 1 : 0)} ${unit}`;
  }

  const rows = $derived.by(() => {
    const list: [string, string][] = [];
    if (caps.sensorName) list.push(["sensor", caps.sensorName]);
    list.push(["resolution", `${caps.widthPx} x ${caps.heightPx} px`]);
    if (caps.pixelSizeUm) list.push(["pixel-size", `${formatNumber(caps.pixelSizeUm, 2)} µm`]);
    const colour = t("profile.devices-camera-one-shot");
    list.push([
      "colour",
      caps.sensorType === "mono"
        ? t("profile.devices-camera-mono")
        : caps.sensorType === "color"
          ? colour
          : `${colour} (${caps.sensorType.toUpperCase()})`,
    ]);
    if (caps.bitDepth > 0) list.push(["depth", `${caps.bitDepth} bit`]);
    if (caps.exposureMaxS > 0) {
      list.push([
        "exposure",
        t("profile.devices-camera-exposure-range", { min: seconds(caps.exposureMinS), max: seconds(caps.exposureMaxS) }),
      ]);
    }
    const now: string[] = [];
    if (caps.gain.canSet && status.gain != null) now.push(`${t("profile.camera-gain")} ${status.gain}`);
    if (caps.offset.canSet && status.offset != null) now.push(`${t("profile.camera-offset")} ${status.offset}`);
    now.push(`${status.binning}x${status.binning}`);
    const mode = caps.readoutModes.length > 1 ? caps.readoutModes[status.readoutMode ?? -1] : undefined;
    if (mode) {
      now.push(
        mode
          .replace("Low conversion gain", t("equipment.lowGain"))
          .replace("High conversion gain", t("equipment.highGain"))
          .replace("Ultra mode", t("equipment.ultra")),
      );
    }
    list.push(["now", now.join(", ")]);
    return list;
  });
</script>

<dl>
  {#each rows as [name, value] (name)}
    <dt>{t(`profile.devices-camera-${name}`)}</dt>
    <dd>{value}</dd>
  {/each}
</dl>

<style>
  dl {
    display: grid;
    grid-template-columns: auto minmax(0, 1fr);
    gap: var(--space-1) var(--space-4);
    margin: 0;
  }

  dt {
    color: var(--color-ink-muted);
  }

  dd {
    margin: 0;
    overflow-wrap: anywhere;
  }
</style>
