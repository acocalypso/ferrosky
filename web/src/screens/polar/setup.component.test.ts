// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
import { cleanup, fireEvent, render, screen } from "@testing-library/svelte";
import { afterEach, expect, test, vi } from "vitest";
import Setup from "./Setup.svelte";

afterEach(cleanup);

const setup = () => {
  const onstart = vi.fn();
  render(Setup, { reason: undefined, mountReason: undefined, busy: false, motors: false, onstart });
  return onstart;
};
const manual = () => fireEvent.click(screen.getByRole("switch", { name: "Rotate the RA axis by hand", hidden: true }));
const start = () => fireEvent.click(screen.getByRole("button", { name: "Start alignment" }));

test("three points are the default and work anywhere", async () => {
  const onstart = setup();
  screen.getByText("Any clear part of the sky.");
  await manual();
  await start();
  expect(onstart.mock.calls[0]![0]).toMatchObject({ method: "threePoint", raStepDeg: 30 });
});

test("the pole method turns once by 90 degrees and offers no start position", async () => {
  const onstart = setup();
  await fireEvent.click(screen.getByRole("radio", { name: "At the pole" }));
  screen.getByText("The camera looks at the pole, turn once, faster.");
  screen.getByText(/turns the RA axis once/);
  expect(screen.queryByRole("switch", { name: "Slew to a start position first", hidden: true })).toBeNull();
  await manual();
  await start();
  expect(onstart.mock.calls[0]![0]).toMatchObject({ method: "pole", raStepDeg: 90, manualMode: true });
  const step = screen.getByRole("textbox", { name: "RA step", hidden: true });
  await fireEvent.input(step, { target: { value: "15" } });
  await fireEvent.blur(step);
  screen.getAllByText("Enter at least 20 degrees in either direction.");
  await start();
  expect(onstart).toHaveBeenCalledOnce();
});
