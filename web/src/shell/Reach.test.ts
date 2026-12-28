// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { cleanup, fireEvent, render, screen } from "@testing-library/svelte";
import { afterEach, expect, it, vi } from "vitest";
import { daemonUrl, setDaemonUrl } from "$core/daemon";
import { session } from "$core/session.svelte";
import { fakeFetch, fakeSocket, json } from "$core/testing";
import Reach from "./Reach.svelte";

afterEach(async () => {
  cleanup();
  await session.logout();
  setDaemonUrl(null);
  localStorage.clear();
  vi.unstubAllGlobals();
});

it("names the silent daemon and offers the others of the network", async () => {
  fakeSocket();
  setDaemonUrl("http://192.168.1.20:7420");
  fakeFetch(({ path }) =>
    path === "/system/principal" ? json({ scope: "admin" }) : json({ hostname: "observatory", instance: { name: "a" } }),
  );
  await session.refresh();
  fakeFetch(() => Promise.reject(new TypeError("failed")));
  await session.refresh();
  expect(session.phase).toBe("offline");

  const services = [{ name: "a", port: 7420, hosts: ["192.168.1.30"], txt: { computer: "garden", instance: "default" } }];
  vi.stubGlobal("Capacitor", {
    getPlatform: () => "ios",
    nativePromise: async () => ({ error: false, errorMessage: null, services }),
  });
  render(Reach, { app: true });
  expect(screen.getByRole("heading", { name: "observatory does not answer" })).toBeTruthy();
  expect(screen.getByText("http://192.168.1.20:7420")).toBeTruthy();
  expect(screen.getByRole("button", { name: "Try again" })).toBeTruthy();
  await fireEvent.click(await screen.findByRole("button", { name: /garden/ }));
  expect(daemonUrl()).toBe("http://192.168.1.30:7420");
});

it("in a browser there is no other daemon to choose", async () => {
  fakeSocket();
  fakeFetch(() => Promise.reject(new TypeError("failed")));
  await session.refresh();
  render(Reach, { app: false });
  expect(screen.getByRole("heading", { name: "Ferrosky does not answer" })).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Connect to another instance" })).toBeNull();
});
