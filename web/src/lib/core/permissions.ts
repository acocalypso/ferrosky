// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import type { Schemas, Scope } from "./api";
import { t } from "./i18n.svelte";

/** Device kinds of a plugin manifest and their names in the locales. */
const DEVICES: Record<string, string> = {
  filterWheel: "filter-wheel",
  flatPanel: "flat-device",
  safety: "safety-monitor",
};

function deviceName(kind: string): string {
  const key = `core.device.${DEVICES[kind] ?? kind}`;
  const text = t(key);
  return text === key ? kind : text;
}

/** What a plugin may do, one line each in plain words. */
export function permissionLines(scope: Scope, permissions: Schemas["PluginPermissionsDto"]): string[] {
  const lines = [t(`core.plugin.may.${scope}`)];
  const devices = permissions.devices ?? [];
  if (devices.length > 0) lines.push(t("core.plugin.may.devices", { devices: devices.map(deviceName).join(", ") }));
  if (permissions.frameStream) lines.push(t("core.plugin.may.frames"));
  if (permissions.network) lines.push(t("core.plugin.may.network"));
  return lines;
}
