// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// Which INDI drivers fit a search and which attached devices still lack a driver.

import type { Schemas } from "$core/api";

export type IndiDriver = Schemas["IndiDriverDto"];
export type UsbDevice = Schemas["UsbDeviceDto"];

/** Most hits a list shows at once. */
export const SHOWN = 20;

/** Families whose drivers talk USB on their own and never ask for a serial port. */
const WITHOUT_PORT = ["CCDs", "Detectors", "Agent"];
export const mayUseSerial = (driver: IndiDriver) => !WITHOUT_PORT.includes(driver.family);

export interface Hit {
  driver: IndiDriver;
  /** The model that matched the search, else the name of the driver. */
  title: string;
}

/** Drivers whose maker, name, program or any model contains every word; installed ones first. */
export function search(drivers: readonly IndiDriver[], query: string): Hit[] {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  if (words.length === 0) return [];
  const has = (text: string) => words.every((word) => text.toLowerCase().includes(word));
  const hits: Hit[] = [];
  for (const driver of drivers) {
    const maker = driver.manufacturer ?? "";
    const model = (driver.models ?? []).find((name) => has(`${maker} ${name}`));
    if (model) hits.push({ driver, title: model });
    else if (has(`${maker} ${driver.name} ${driver.id}`)) hits.push({ driver, title: driver.name });
  }
  return hits.sort((a, b) => Number(b.driver.installed) - Number(a.driver.installed));
}

export const usbName = (device: UsbDevice) =>
  device.product ?? device.manufacturer ?? `${hex(device.vendorId)}:${hex(device.productId)}`;
const hex = (id: number) => id.toString(16).padStart(4, "0").toUpperCase();

/** Attached devices Ferrosky knows that no installed driver can use. */
export const withoutDriver = (devices: readonly UsbDevice[]) =>
  devices.filter((device) => device.candidates.length > 0 && !device.candidates.some((c) => c.installed));
