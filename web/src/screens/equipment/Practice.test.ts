// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/svelte";
import { afterEach, expect, it, vi } from "vitest";
import { session } from "$core/session.svelte";
import { fakeFetch, fakeSocket, json } from "$core/testing";
import Practice from "./Practice.svelte";

afterEach(async () => {
  cleanup();
  await session.logout();
  vi.unstubAllGlobals();
});

async function setup(caps: object, props = {}, scope = "admin") {
  fakeSocket();
  const calls = fakeFetch(({ path }) => {
    if (path === "/system/principal") return json({ scope });
    if (path === "/system/capabilities") return json(caps);
    if (path === "/system/practice") return new Response(null, { status: 202 });
    return json({ hostname: "pi", instance: { name: "main" } });
  });
  await session.refresh();
  render(Practice, { connected: false, sequenceRunning: false, ...props });
  return () => calls.filter((c) => c.path === "/system/practice");
}

/** Press the button of the question, not the one that opened it. */
async function answer(name: string) {
  await waitFor(() => expect(screen.getAllByRole("button", { name, hidden: true })).toHaveLength(2));
  await fireEvent.click(screen.getAllByRole("button", { name, hidden: true })[1]!);
}

it("starts practising after a question that names the restart", async () => {
  const sent = await setup({ simulatorEnabled: false, practice: false });
  await fireEvent.click(await screen.findByRole("button", { name: "Practise with simulators", hidden: true }));
  expect(await screen.findByText(/Ferrosky restarts for this/)).toBeTruthy();
  expect(sent()).toHaveLength(0);
  await answer("Practise with simulators");
  await waitFor(() => expect(sent()).toHaveLength(1));
  expect(sent()[0]).toMatchObject({ method: "PUT", body: { enabled: true } });
});

it("ends practising, but not what a file switched on", async () => {
  await setup({ simulatorEnabled: true, practice: true }, { connected: true });
  expect(await screen.findByRole("button", { name: "Stop practising" })).toBeTruthy();
  cleanup();
  await setup({ simulatorEnabled: true, practice: false });
  expect(await screen.findByText(/ferroskyd\.toml/)).toBeTruthy();
  expect(screen.queryByRole("button")).toBeNull();
});

it("says why it cannot start", async () => {
  await setup({ simulatorEnabled: false, practice: false }, { connected: true });
  const button = await screen.findByRole("button", { name: "Practise with simulators", hidden: true });
  expect(button.getAttribute("aria-disabled")).toBe("true");
  expect(await screen.findByText("Disconnect the connected devices first.")).toBeTruthy();
});
