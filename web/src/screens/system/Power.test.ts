// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/svelte";
import { afterEach, expect, it, vi } from "vitest";
import { session } from "$core/session.svelte";
import { fakeFetch, fakeSocket, json } from "$core/testing";
import Power from "./Power.svelte";

afterEach(async () => {
  cleanup();
  await session.logout();
  vi.unstubAllGlobals();
});

async function page(hostPower: boolean, scope = "admin") {
  fakeSocket();
  const calls = fakeFetch(({ path, method }) => {
    if (path === "/system/principal") return json({ scope });
    if (path === "/system/info") return json({ hostname: "pi", instance: { name: "main" } });
    if (path === "/system/capabilities") return json({ hostPower });
    if (method === "POST") return new Response(null, { status: 202 });
    if (path.startsWith("/jobs")) return json({ items: [{ id: "1", kind: "sequence.run", state: "running" }] });
    return json({});
  });
  await session.refresh();
  render(Power);
  return calls.filter.bind(calls, (call: { method: string }) => call.method === "POST") as () => { path: string }[];
}
const button = (name: string) => screen.getByRole<HTMLButtonElement>("button", { name });
const off = (name: string) => button(name).getAttribute("aria-disabled") === "true";

it("shuts the computer down only after a confirmation that names running work", async () => {
  const sent = await page(true);
  await fireEvent.click(button("Shut down computer"));
  const dialog = await screen.findByRole("alertdialog").catch(() => screen.findByRole("dialog"));
  expect(dialog.textContent).toContain("Something is running");
  expect(sent()).toEqual([]);
  await fireEvent.click(within(dialog).getByRole("button", { name: "Shut down computer" }));
  await waitFor(() => expect(sent().map((call) => call.path)).toEqual(["/system/host/shutdown"]));
});

it("says why the computer cannot be shut down, and still restarts Ferrosky", async () => {
  await page(false);
  await screen.findByText("Ferrosky may not restart or shut down this computer.");
  expect(off("Restart computer")).toBe(true);
  expect(off("Shut down computer")).toBe(true);
  expect(off("Restart Ferrosky")).toBe(false);
});

it("needs admin rights", async () => {
  await page(true, "read");
  expect(off("Restart Ferrosky")).toBe(true);
  expect(screen.getByText(/needs the admin scope/)).toBeTruthy();
});
