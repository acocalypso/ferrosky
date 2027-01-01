// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/svelte";
import { afterEach, expect, it, vi } from "vitest";
import { session } from "$core/session.svelte";
import { fakeFetch, fakeSocket, json } from "$core/testing";
import DeviceDialog from "./DeviceDialog.svelte";

afterEach(async () => {
  cleanup();
  await session.logout();
  vi.unstubAllGlobals();
});

const SUMMARY = "Not found? Enter an Alpaca address";
const ONE = "192.168.1.20:11111/api/v1/telescope/1";

/** A daemon whose search finds the mount of every server that is entered. */
async function daemon(scope: string, urls: string[] = []) {
  fakeSocket();
  const mounts = () =>
    urls.map((url) => ({ id: `alpaca:${url}`, kind: "mount", name: url, displayName: `Mount of ${url}`, backend: "alpaca" }));
  let found = [{ id: "sim:mount", kind: "mount", name: "Simulator Mount", displayName: "Simulator Mount", backend: "sim" }];
  const calls = fakeFetch(({ method, path, body }) => {
    if (path === "/system/principal") return json({ scope });
    if (path === "/devices/mount/available") return json({ items: found });
    if (path === "/devices/mount/rescan") return json({ items: (found = [...found.slice(0, 1), ...mounts()]) });
    if (path === "/devices/alpaca/hosts") {
      if (method === "PUT") urls = (body as { urls: string[] }).urls;
      return json({ urls });
    }
    return json({ hostname: "pi", instance: { name: "main" } });
  });
  await session.refresh();
  return calls;
}

async function unfold() {
  const details = (await screen.findByText(SUMMARY)).closest("details")!;
  details.open = true;
  await fireEvent(details, new Event("toggle"));
  await screen.findByLabelText("Server address");
}

it("an Alpaca address entered in the dialog is saved and searched at once", async () => {
  const calls = await daemon("admin");
  const onchoose = vi.fn();
  render(DeviceDialog, { kind: "mount", chosen: null, onchoose, onclose: () => {} });
  await unfold();
  await fireEvent.input(screen.getByLabelText("Server address"), { target: { value: " 192.168.1.20:11111/ " } });
  await fireEvent.input(screen.getByLabelText("Device number"), { target: { value: "1" } });
  await fireEvent.click(screen.getByRole("button", { name: "Add" }));
  await fireEvent.click(await screen.findByRole("button", { name: new RegExp(`Mount of ${ONE}`) }));
  expect(onchoose).toHaveBeenCalledWith(`alpaca:${ONE}`);
  const changes = calls.filter((call) => call.method !== "GET");
  expect(changes.map(({ method, path, body }) => [method, path, body])).toEqual([
    ["PUT", "/devices/alpaca/hosts", { urls: [ONE] }],
    ["POST", "/devices/mount/rescan", null],
  ]);

  // Removing it searches again too: the device is gone from the list.
  await fireEvent.click(screen.getByRole("button", { name: `Remove ${ONE}` }));
  await waitFor(() => expect(screen.queryByRole("button", { name: /Mount of/ })).toBeNull());
  expect(calls.findLast((call) => call.method === "PUT")?.body).toEqual({ urls: [] });
});

it("a number that is none is refused before it is sent", async () => {
  const calls = await daemon("admin");
  render(DeviceDialog, { kind: "mount", chosen: null, onchoose: () => {}, onclose: () => {} });
  await unfold();
  await fireEvent.input(screen.getByLabelText("Server address"), { target: { value: "192.168.1.20:11111" } });
  await fireEvent.input(screen.getByLabelText("Device number"), { target: { value: "one" } });
  await waitFor(() => expect(screen.getByLabelText("Device number").getAttribute("aria-invalid")).toBe("true"));
  await fireEvent.click(screen.getByRole("button", { name: "Add" }));
  expect(calls.every((call) => call.method === "GET")).toBe(true);
});

it("without the admin scope the servers are shown but cannot be changed", async () => {
  const calls = await daemon("control", ["192.168.1.20:11111"]);
  render(DeviceDialog, { kind: "mount", chosen: null, onchoose: () => {}, onclose: () => {} });
  await unfold();
  await fireEvent.click(screen.getByRole("button", { name: "Remove 192.168.1.20:11111" }));
  expect(calls.every((call) => call.method === "GET")).toBe(true);
});

it("the guider and the devices of another instance have no Alpaca address", async () => {
  await daemon("admin");
  const props = { chosen: null, onchoose: () => {}, onclose: () => {} };
  const { unmount } = render(DeviceDialog, { kind: "guider", ...props });
  expect(screen.queryByText(SUMMARY)).toBeNull();
  unmount();
  render(DeviceDialog, { kind: "mount", title: "Mount for second", ...props });
  await screen.findByRole("button", { name: /Simulator Mount/ });
  expect(screen.queryByText(SUMMARY)).toBeNull();
});
