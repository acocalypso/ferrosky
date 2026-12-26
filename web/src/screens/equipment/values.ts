// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// The one live value of a slot in the overview.

import type { Schemas } from "$core/api";
import { formatNumber } from "$core/format";
import { t } from "$core/i18n.svelte";
import type { Kind } from "./kinds";

export function keyValue(kind: Kind, status: unknown): string {
  if (!status) return "";
  switch (kind) {
    case "camera":
    case "guideCamera": {
      const s = status as Schemas["CameraStatusDto"];
      return s.temperatureC == null ? t(`equipment.cameraState.${s.state}`) : `${formatNumber(s.temperatureC, 1)} °C`;
    }
    case "mount": {
      const s = status as Schemas["MountStatusDto"];
      return t(s.atPark ? "equipment.parked" : s.slewing ? "equipment.slewing" : s.tracking ? "equipment.tracking" : "equipment.notTracking");
    }
    case "focuser":
      return String((status as Schemas["FocuserStatusDto"]).position);
    case "filterWheel": {
      const s = status as Schemas["FilterWheelStatusDto"];
      return s.moving ? t("equipment.moving") : (s.filterName ?? "");
    }
    case "rotator":
      return `${formatNumber((status as Schemas["RotatorStatusDto"]).positionDeg, 1)}°`;
    case "dome": {
      const s = status as Schemas["DomeStatusDto"];
      return s.shutter ? t(`equipment.shutterState.${s.shutter}`) : s.azimuthDeg == null ? "" : `${formatNumber(s.azimuthDeg, 1)}°`;
    }
    case "flatDevice": {
      const s = status as Schemas["FlatDeviceStatusDto"];
      return s.cover ? t(`equipment.coverState.${s.cover}`) : "";
    }
    case "switch":
      return t("equipment.channels", { count: (status as Schemas["SwitchStatusDto"]).channels.length });
    case "weather": {
      const r = (status as Schemas["WeatherStatusDto"]).readings.find((x) => x.sensor === "temperature");
      return r?.value == null ? "" : `${formatNumber(r.value, 1)} °C`;
    }
    case "safetyMonitor": {
      const safe = (status as Schemas["SafetyMonitorStatusDto"]).safe;
      return t(safe === true ? "equipment.safe" : safe === false ? "equipment.unsafe" : "equipment.safetyUnknown");
    }
    case "guider":
      return "";
  }
}
