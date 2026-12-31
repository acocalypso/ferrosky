// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/svelte";
import { afterEach, expect, it, vi } from "vitest";
import { session } from "$core/session.svelte";
import { fakeFetch, fakeSocket, json } from "$core/testing";
import InstanceDevices from "./InstanceDevices.svelte";

afterEach(async () => {
  cleanup();
  await session.logout();
  vi.unstubAllGlobals();
});

const instance = { name: "guide", port: 7421, state: "running", main: false, current: false, managed: true, busy: false } as never;
const rig = (more: object = {}) =>
  ({
    instance: "guide",
    known: true,
    assignable: true,
    profile: "Garden",
    devices: [
      { kind: "guider", deviceId: "guider:internal", connected: false },
      { kind: "camera", deviceId: "sim:camera", name: "Main camera", connected: false, sharedWith: ["main"] },
    ],
    ...more,
  }) as never;
const props = { instance, reason: undefined, onchange: () => {} };

it("sums up the devices and warns about one that another instance wants too", () => {
  render(InstanceDevices, { ...props, rig: rig(), open: false });
  expect(screen.getByText(/^Camera: Main camera, Guider: /)).toBeTruthy();
  expect(screen.getByRole("status").textContent).toBe("Main camera is also chosen in main. Only one instance can connect it.");
});

it("assigns a device to the other instance", async () => {
  fakeSocket();
  const calls = fakeFetch(({ path, method }) => {
    if (path === "/system/principal") return json({ scope: "admin" });
    if (path === "/system/info") return json({ hostname: "pi", instance: { name: "main" } });
    if (method === "PUT") return new Response(null, { status: 204 });
    if (path.endsWith("/available"))
      return json({ items: [{ id: "sim:camera-2", kind: "camera", backend: "sim", name: "Second", displayName: "Second" }] });
    return json({});
  });
  await session.refresh();
  const onchange = vi.fn();
  render(InstanceDevices, { ...props, rig: rig(), open: true, onchange });
  await fireEvent.click(screen.getByRole("button", { name: "Change Camera of guide" }));
  await fireEvent.click(await screen.findByRole("button", { name: /Second/ }));
  await waitFor(() => expect(onchange).toHaveBeenCalled());
  const saved = calls.find((call) => call.method === "PUT");
  expect(saved?.path).toBe("/system/instances/guide/devices/camera");
  expect(saved?.body).toEqual({ deviceId: "sim:camera-2" });
});

it("a connected device and a foreign instance cannot be changed, with a reason", () => {
  const connected = rig({ devices: [{ kind: "camera", deviceId: "sim:camera", name: "Main camera", connected: true }] });
  const view = render(InstanceDevices, { ...props, rig: connected, open: true });
  expect(screen.queryByRole("button", { name: "Change Camera of guide" })).toBeNull();
  expect(screen.getByText(/disconnect it in its instance first/)).toBeTruthy();
  view.unmount();
  render(InstanceDevices, { ...props, instance: { ...(instance as object), managed: false } as never, rig: rig({ assignable: false }), open: true });
  expect(screen.getByText(/did not start this instance/)).toBeTruthy();
});
