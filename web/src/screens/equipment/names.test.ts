// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/svelte";
import { afterEach, expect, it, vi } from "vitest";
import { session } from "$core/session.svelte";
import { fakeFetch, fakeSocket, json, problem } from "$core/testing";
import DeviceName from "./DeviceName.svelte";
import Slot from "./Slot.svelte";

afterEach(async () => {
  cleanup();
  await session.logout();
  vi.unstubAllGlobals();
});

async function signedIn(put: () => Response) {
  fakeSocket();
  const calls = fakeFetch(({ path, method }) => {
    if (method === "PUT") return put();
    if (path === "/system/principal") return json({ scope: "admin" });
    if (path.endsWith("/available")) return json({ items: [] });
    return json({ hostname: "pi", instance: { name: "main" } });
  });
  await session.refresh();
  return calls;
}
const device = { id: "sim:camera", kind: "camera", backend: "sim", name: "Simulator Camera", displayName: "Simulator Camera" };

it("gives a device an own name", async () => {
  const calls = await signedIn(() => json({ names: {} }));
  render(DeviceName, { kind: "camera", device: device as never });
  await fireEvent.click(screen.getByRole("button", { name: "Rename Simulator Camera" }));
  expect(screen.queryByRole("button", { name: "Use the driver's name" })).toBeNull();
  await fireEvent.input(screen.getByRole("textbox"), { target: { value: " Main camera " } });
  await fireEvent.click(screen.getByRole("button", { name: "Save name" }));
  await waitFor(() => expect(screen.queryByRole("textbox")).toBeNull());
  expect(calls.find((call) => call.method === "PUT")?.body).toEqual({ deviceId: "sim:camera", name: "Main camera" });
});

it("goes back to the name of the driver and says it", async () => {
  const calls = await signedIn(() => json({ names: {} }));
  render(DeviceName, { kind: "camera", device: { ...device, displayName: "Main camera", renamed: true } as never });
  await fireEvent.click(screen.getByRole("button", { name: "Rename Main camera" }));
  expect(screen.getByText("The driver calls this device Simulator Camera.")).toBeTruthy();
  await fireEvent.click(screen.getByRole("button", { name: "Use the driver's name" }));
  await waitFor(() => expect(calls.find((call) => call.method === "PUT")?.body).toEqual({ deviceId: "sim:camera", name: null }));
});

it("keeps the dialog open with the reason when the name is refused", async () => {
  await signedIn(() => problem(422, { reason: "device-name-invalid", reasonArgs: { max: "64" } }));
  render(DeviceName, { kind: "camera", device: device as never });
  await fireEvent.click(screen.getByRole("button", { name: "Rename Simulator Camera" }));
  await fireEvent.input(screen.getByRole("textbox"), { target: { value: "x" } });
  await fireEvent.click(screen.getByRole("button", { name: "Save name" }));
  expect(await screen.findByText(/Use 1 to 64 characters/)).toBeTruthy();
});

it("names a chosen device that no search has found", async () => {
  await signedIn(() => json({}));
  render(Slot, {
    kind: "camera",
    connected: false,
    faulted: false,
    own: "Main camera",
    name: null,
    chosen: "zwo:1",
    value: "",
    lastError: null,
    inUse: false,
    reason: undefined,
    onchoose: async () => true,
    onshow: () => {},
  });
  expect(screen.getByText("Main camera")).toBeTruthy();
});
