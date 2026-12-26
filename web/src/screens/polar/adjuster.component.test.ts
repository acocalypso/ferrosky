// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { adjuster, step } from "./adjuster.fixture";

const api = vi.hoisted(() => ({ GET: vi.fn(), PUT: vi.fn(), POST: vi.fn() }));
vi.mock("$core/session.svelte", () => ({ session: { can: () => true, phase: "online" } }));
vi.mock("$core/api", async (original) => ({
  ...(await original<object>()),
  api,
  unwrap: (answer: unknown) => Promise.resolve(answer),
}));

import Adjuster from "./Adjuster.svelte";
import AdjusterLine from "./AdjusterLine.svelte";

beforeEach(() => vi.clearAllMocks());
afterEach(cleanup);

const onchanged = () => Promise.resolve();
const button = (name: string | RegExp) => screen.getByRole("button", { name });
const blocked = (name: string | RegExp) => button(name).getAttribute("aria-disabled") === "true";

test("without a configured adjuster there is one sentence and the setup", async () => {
  render(Adjuster, { dto: adjuster({ kind: "none", connected: false }), onchanged });
  screen.getByText(/Motors on the wedge can turn the knobs/);
  await fireEvent.click(button("Set up a polar adjuster"));
  await fireEvent.click(button("Save and connect"));
  await waitFor(() => expect(api.PUT).toHaveBeenCalledOnce());
  expect(api.PUT.mock.calls[0]![1].body).toEqual({ kind: "simulator", address: "", automatic: true });
});

test("connected with a missing gear ratio: warning, measurement and no other device", async () => {
  render(Adjuster, { dto: adjuster({ gearRatioMissing: ["altitude"] }), onchanged });
  screen.getByText(/Altitude: The gear ratio is missing/);
  expect(blocked("Other device")).toBe(true);
  expect(screen.getAllByText("Disconnect the polar adjuster to choose another device.").length).toBeGreaterThan(0);
  expect(blocked("Go to home")).toBe(true);
  expect(screen.queryByRole("button", { name: "Stop the motors" })).toBeNull();
  await fireEvent.click(button("Measure the gear ratio"));
  expect(api.POST.mock.calls[0]).toEqual(["/polar-alignment/adjuster/calibrate", { body: { axis: "altitude" } }]);
});

test("while it moves everything is blocked with the reason, except stop", async () => {
  render(Adjuster, { dto: adjuster({ operation: "move" }), onchanged });
  screen.getByText("Simulator: moving");
  // Once as a visible line; the buttons carry it for screen readers.
  screen.getByText("Wait until the polar adjuster has finished, or stop the motors.", { selector: "p.why" });
  expect(blocked("Azimuth +5′")).toBe(true);
  expect(blocked("Disconnect")).toBe(true);
  expect(blocked("Stop the motors")).toBe(false);
  await fireEvent.click(button("Stop the motors"));
  expect(api.POST.mock.calls[0]![0]).toBe("/polar-alignment/adjuster/stop");
});

test("changed settings keep unknown fields and can be discarded", async () => {
  const dto = adjuster();
  const settings = { ...dto.settings!, future: { kept: 1 } } as typeof dto.settings;
  render(Adjuster, { dto: { ...dto, settings }, onchanged });
  expect(screen.queryByRole("button", { name: "Discard" })).toBeNull();
  const wait = () => screen.getByRole<HTMLInputElement>("textbox", { name: "Wait after a move", hidden: true });
  const type = async (value: string) => {
    await fireEvent.input(wait(), { target: { value } });
    await fireEvent.blur(wait());
  };
  await type("7");
  await fireEvent.click(screen.getByRole("button", { name: "Discard", hidden: true }));
  expect(wait().value).toBe("2");
  expect(screen.queryByRole("button", { name: "Discard", hidden: true })).toBeNull();
  await type("9");
  await fireEvent.click(screen.getByRole("button", { name: "Save", hidden: true }));
  await waitFor(() => expect(api.PUT).toHaveBeenCalledOnce());
  expect(api.PUT.mock.calls[0]![1].body).toEqual({
    kind: "simulator",
    address: "",
    settings: { ...settings, settleS: 9 },
    confirmMoveCap: false,
  });
});

test("the alignment line stops the motors only while they are at work", async () => {
  const onstop = vi.fn();
  const { rerender } = render(AdjusterLine, { step: step(), busy: false, reason: undefined, onstop });
  screen.getByText(/moved azimuth \+2.1′, altitude -0.8′/);
  await fireEvent.click(button("Stop the motors"));
  expect(onstop).toHaveBeenCalledOnce();
  await rerender({ step: step({ outcome: "skipped", reason: "unstable", automatic: false }) });
  screen.getByText("Motors: measurement skipped, it was unstable.");
  screen.getByText(/Go on by hand/);
  expect(screen.queryByRole("button", { name: "Stop the motors" })).toBeNull();
});

test("another program shows its state and none of the controls of a device", async () => {
  const available = [{ kind: "external" as const, name: "raw", serial: false, network: false }];
  const dto = (patch: Parameters<typeof adjuster>[0]) =>
    adjuster({ kind: "external", available, capabilities: null, settings: null, status: null, ...patch });
  const { rerender } = render(Adjuster, { dto: dto({ connected: false }), onchanged });
  screen.getByText("Other program: waiting for the program");
  screen.getByText(/moves the axes with its own motors/);
  await rerender({ dto: dto({ connected: false, controller: { name: "My rig", ready: false, detail: "no power" } }) });
  screen.getByText("Other program: My rig is connected, its motors are not ready (no power)");
  await rerender({ dto: dto({ controller: { name: "My rig", ready: true } }) });
  screen.getByText("Other program: My rig is ready");
  for (const name of ["Connect", "Disconnect", "Remember as home"]) {
    expect(screen.queryByRole("button", { name })).toBeNull();
  }
  expect(screen.queryByText("Move from here")).toBeNull();
  await fireEvent.click(button("Other device"));
  await fireEvent.click(button("Save"));
  await waitFor(() => expect(api.PUT).toHaveBeenCalledOnce());
  expect(api.PUT.mock.calls[0]![1].body).toEqual({ kind: "external", address: "" });
  expect(api.POST).not.toHaveBeenCalled();
});
