// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/svelte";
import { afterEach, expect, it, vi } from "vitest";
import { session } from "$core/session.svelte";
import { fakeFetch, fakeSocket, json } from "$core/testing";
import DriverSetup from "./DriverSetup.svelte";

afterEach(async () => {
  cleanup();
  await session.logout();
  vi.unstubAllGlobals();
});

const driver = (id: string, name: string, more: object) => ({ id, name, family: "Telescopes", installed: true, models: [], suggestedFor: [], ...more });

it("a general USB adapter gets a choice of drivers until one is chosen", async () => {
  fakeSocket();
  fakeFetch(({ path }) => {
    if (path === "/system/principal") return json({ scope: "admin" });
    if (path === "/devices/usb" || path === "/system/serial-ports") return json({ items: [] });
    if (path === "/devices/alpaca/hosts") return json({ urls: [] });
    if (path === "/indi/server")
      return json({ configured: { mode: "managed", host: "127.0.0.1", port: 7624, drivers: [], ports: {} }, running: false, managedSupported: true, setup: { serverInstalled: true } });
    if (path === "/indi/drivers")
      return json({
        items: [
          driver("indi_eqmod_telescope", "EQMod Mount", { installed: false, package: "indi-eqmod", possibleFor: ["USB Serial"] }),
          driver("indi_lx200_OnStep", "LX200 OnStep", { possibleFor: ["USB Serial"] }),
          driver("indi_asi_ccd", "ZWO CCD", {}),
        ],
      });
    return json({ hostname: "pi", instance: { name: "main" } });
  });
  await session.refresh();
  const { container } = render(DriverSetup);
  const details = container.querySelector("details")!;
  details.open = true;
  await fireEvent(details, new Event("toggle"));
  await screen.findByText(/connected to the USB adapter USB Serial/);
  // The missing one names its package and has no button.
  expect(screen.getByText(/Install the package indi-eqmod/)).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Add EQMod Mount" })).toBeNull();
  await fireEvent.click(screen.getByRole("button", { name: "Add LX200 OnStep" }));
  await waitFor(() => expect(screen.queryByText(/connected to the USB adapter/)).toBeNull());
  expect(screen.getByText("indi_lx200_OnStep")).toBeTruthy();
});
