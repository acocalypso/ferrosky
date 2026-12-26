// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
import { fireEvent, render, screen, waitFor } from "@testing-library/svelte";
import { expect, test, vi } from "vitest";
import { EMPTY, type Measurement, type View } from "./model";

const patch = vi.hoisted(() => vi.fn());
vi.mock("$core/session.svelte", () => ({ session: { can: () => true, phase: "online" } }));
vi.mock("$core/api", async (original) => ({
  ...(await original<object>()),
  api: { GET: () => ({ id: "p1" }), PATCH: patch },
  unwrap: (answer: unknown) => Promise.resolve(answer),
}));

import Knobs from "./Knobs.svelte";

const view = (sampleIndex: number, azimuthErrorArcmin: number): View => ({
  ...EMPTY,
  good: { at: 0, m: { sampleIndex, azimuthErrorArcmin, altitudeErrorArcmin: 0, northern: true } as Measurement },
});
const button = (name: string) => screen.getByRole("button", { name });

test("one turn is measured with a fresh picture and stored in the profile", async () => {
  const { rerender } = render(Knobs, { view: view(4, 40), stale: null });
  await fireEvent.click(button("Start measuring"));
  await rerender({ view: view(5, 22), stale: null });
  await fireEvent.click(button("I have turned it"));
  // The picture that was open while turning does not count.
  await rerender({ view: view(6, 15), stale: null });
  expect(patch).not.toHaveBeenCalled();
  await rerender({ view: view(7, 10), stale: null });
  await waitFor(() => expect(patch).toHaveBeenCalledOnce());
  expect(patch.mock.calls[0]![1]).toMatchObject({
    params: { path: { id: "p1" } },
    body: { telescope: { azimuthKnobArcminPerTurn: 30, azimuthKnobClockwise: "left" } },
  });
  await screen.findByText(/one turn moves the axis by 30/);
});
