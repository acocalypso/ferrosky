// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/svelte";
import { afterEach, describe, expect, it, vi } from "vitest";
import { session } from "$core/session.svelte";
import { fakeFetch, fakeSocket, json } from "$core/testing";
import ResumeOffer from "./ResumeOffer.svelte";

const offer = {
  startedAt: "2026-12-23T20:00:00Z",
  savedAt: "2026-12-23T23:00:00Z",
  earlierNight: false,
  done: 1,
  total: 3,
  next: { id: "n", kind: "imaging.takeExposure", completed: 2, count: 6 },
  targetName: "M 31",
  movesMount: true,
  needsAdmin: false,
};

async function setup(first: object | null, scope = "control") {
  let current = first;
  fakeSocket();
  const calls = fakeFetch(({ path, method }) => {
    if (path === "/sequencer/resume") {
      if (method === "GET") return json({ offer: current });
      if (method === "DELETE") current = null;
      return method === "DELETE" ? new Response(null, { status: 204 }) : json({ id: "job" }, 202);
    }
    if (path === "/system/info") return json({ apiVersion: "1.0.0", instance: { name: "a" } });
    if (path === "/system/principal") return json({ scope });
    return json({});
  });
  await session.refresh();
  render(ResumeOffer);
  await waitFor(() => expect(calls.some((c) => c.path === "/sequencer/resume")).toBe(true));
  return (method: string) =>
    calls.filter((c) => c.path === "/sequencer/resume" && c.method === method).length;
}

/** Press the button of the question, not the one that opened it. */
async function answer(name: string) {
  await waitFor(() => expect(screen.getAllByRole("button", { name, hidden: true })).toHaveLength(2));
  await fireEvent.click(screen.getAllByRole("button", { name, hidden: true })[1]!);
}

afterEach(async () => {
  cleanup();
  await session.logout();
  vi.unstubAllGlobals();
});

describe("offer to continue a sequence", () => {
  it("continues only after a second question that names the movement", async () => {
    const sent = await setup(offer);
    expect(await screen.findByText(/, 3 of 6 \(M 31\)/)).toBeTruthy();
    await fireEvent.click(screen.getByRole("button", { name: "Continue sequence" }));
    expect(await screen.findByText(/slews the telescope/)).toBeTruthy();
    expect(sent("POST")).toBe(0);
    await answer("Continue sequence");
    await waitFor(() => expect(sent("POST")).toBe(1));
  });

  it("goes away when it is discarded", async () => {
    const sent = await setup({ ...offer, earlierNight: true });
    expect(await screen.findByText(/earlier night/)).toBeTruthy();
    await fireEvent.click(screen.getByRole("button", { name: "Discard" }));
    await answer("Discard");
    await waitFor(() => expect(screen.queryByText(/was interrupted/)).toBeNull());
    expect(sent("DELETE")).toBe(1);
  });

  it("shows why the last attempt failed and needs the control scope", async () => {
    const error = { status: 409, title: "x", code: "x", reason: "sequence-resume-parked" };
    await setup({ ...offer, error }, "read");
    expect((await screen.findByRole("alert")).textContent).toMatch(/park/i);
    const button = screen.getByRole("button", { name: "Continue sequence" });
    expect(button.getAttribute("aria-disabled")).toBe("true");
  });

  it("shows nothing without an interrupted run", async () => {
    await setup(null);
    expect(screen.queryByRole("button")).toBeNull();
  });
});
