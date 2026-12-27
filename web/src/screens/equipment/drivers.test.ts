// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
import { expect, test } from "vitest";
import { search, withoutDriver, type IndiDriver, type UsbDevice } from "./drivers";

const driver = (id: string, name: string, models: string[], installed = true): IndiDriver => ({
  id,
  name,
  family: "Telescopes",
  manufacturer: "iOptron",
  version: null,
  installed,
  models,
  suggestedFor: [],
});

test("a driver is found by any of its models, installed ones first", () => {
  const drivers = [
    driver("indi_ieq_telescope", "iEQ", ["iOptron CEM25"], false),
    driver("indi_ioptronv3_telescope", "iOptron v3", ["iOptron CEM26", "iOptron GEM28"]),
  ];
  expect(search(drivers, "gem28")).toEqual([{ driver: drivers[1], title: "iOptron GEM28" }]);
  expect(search(drivers, "ioptron cem").map((hit) => hit.title)).toEqual(["iOptron CEM26", "iOptron CEM25"]);
  expect(search(drivers, "ioptronv3").map((hit) => hit.title)).toEqual(["iOptron v3"]);
  expect(search(drivers, " ")).toEqual([]);
});

test("only known devices without any installed driver are reported", () => {
  const device = (installed: boolean[]): UsbDevice => ({
    id: "1",
    vendorId: 1,
    productId: 2,
    manufacturer: null,
    product: null,
    serialNumber: null,
    candidates: installed.map((it) => ({ name: "x", backend: "native", installed: it, install: "" })),
  });
  expect(withoutDriver([device([]), device([false, true]), device([false, false])])).toHaveLength(1);
});
