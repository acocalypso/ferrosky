// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// The address of an Alpaca server, or of one device on it.
import type { Kind } from "./kinds";

/** The class of a kind in the address of an Alpaca device; the guider has none. */
const CLASS: Partial<Record<Kind, string>> = {
  camera: "camera",
  guideCamera: "camera",
  mount: "telescope",
  focuser: "focuser",
  filterWheel: "filterwheel",
  rotator: "rotator",
  dome: "dome",
  flatDevice: "covercalibrator",
  safetyMonitor: "safetymonitor",
  switch: "switch",
  weather: "observingconditions",
};
/** ASCOM numbers devices with 32 bits. */
const HIGHEST = 0xffff_ffff;

/** Whether `number` is empty, which means every device of the server, or the number of one. */
export const validNumber = (number: string): boolean =>
  number.trim() === "" || (/^\d+$/.test(number.trim()) && Number(number) <= HIGHEST);

/** The address to store: the server, or with a number only this device of it. */
export function alpacaAddress(server: string, kind: Kind, number: string): string | null {
  const host = server.trim();
  if (!host || !validNumber(number)) return null;
  const name = CLASS[kind];
  if (!number.trim() || !name) return host;
  return `${host.replace(/\/+$/, "")}/api/v1/${name}/${Number(number)}`;
}
