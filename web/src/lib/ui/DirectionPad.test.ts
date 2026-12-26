// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { cleanup, fireEvent, render } from "@testing-library/svelte";
import { tick } from "svelte";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import DirectionPad from "./DirectionPad.svelte";

const labels = { north: "North", south: "South", east: "East", west: "West" };
let hidden = false;

beforeEach(() => {
  hidden = false;
  Object.defineProperty(document, "hidden", { configurable: true, get: () => hidden });
});
afterEach(cleanup);

function setup(extra: { disabled?: boolean; disabledReason?: string } = {}) {
  const onstart = vi.fn();
  const onstop = vi.fn();
  const props = { label: "Mount", labels, marks: labels, onstart, onstop, ...extra };
  const view = render(DirectionPad, props);
  const button = (name: string) => view.getByRole("button", { name });
  return { view, props, onstart, onstop, button, north: button("North") };
}
const down = (element: Element, pointerId = 1, button = 0) =>
  fireEvent.pointerDown(element, { pointerId, button });

describe("DirectionPad", () => {
  it.each([
    ["release", (b: Element) => fireEvent.pointerUp(b, { pointerId: 1 })],
    ["release outside", () => fireEvent.pointerUp(window, { pointerId: 1 })],
    ["pointercancel", (b: Element) => fireEvent.pointerCancel(b, { pointerId: 1 })],
    ["lost capture", (b: Element) => fireEvent(b, new PointerEvent("lostpointercapture", { pointerId: 1 }))],
    ["button blur", (b: Element) => fireEvent.blur(b)],
    ["window blur", () => fireEvent.blur(window)],
    ["page hide", () => fireEvent(window, new Event("pagehide"))],
    ["visibility hidden", () => ((hidden = true), fireEvent(document, new Event("visibilitychange")))],
    ["Escape", (b: Element) => fireEvent.keyDown(b, { key: "Escape" })],
  ])("stops exactly once on %s", async (_, end) => {
    const { north, onstart, onstop } = setup();
    await down(north);
    expect(onstart).toHaveBeenCalledExactlyOnceWith("north");
    expect(north.getAttribute("aria-pressed")).toBe("true");
    await end(north);
    await fireEvent.pointerUp(north, { pointerId: 1 });
    await fireEvent.blur(window);
    expect(onstop).toHaveBeenCalledOnce();
    expect(north.getAttribute("aria-pressed")).toBe("false");
  });

  it("stops when destroyed while held", async () => {
    const { view, north, onstop } = setup();
    await down(north);
    view.unmount();
    expect(onstop).toHaveBeenCalledOnce();
  });

  it.each([{ disabled: true }, { disabledReason: "Not connected" }])(
    "stops when it becomes unavailable while held: %o",
    async (change) => {
      const { view, props, north, onstart, onstop } = setup();
      await down(north);
      await view.rerender({ ...props, ...change });
      await tick();
      expect(onstop).toHaveBeenCalledOnce();
      await down(north, 2);
      await fireEvent.keyDown(north, { key: " " });
      expect(onstart).toHaveBeenCalledOnce();
      expect(north.getAttribute("aria-disabled")).toBe("true");
    },
  );

  it("ignores a second finger and only the first finger stops", async () => {
    const { north, button, onstart, onstop } = setup();
    const east = button("East");
    await down(north, 1);
    await down(east, 2);
    await fireEvent.keyDown(east, { key: " " });
    await fireEvent.pointerUp(east, { pointerId: 2 });
    expect(onstart).toHaveBeenCalledOnce();
    expect(onstop).not.toHaveBeenCalled();
    await fireEvent.pointerUp(north, { pointerId: 1 });
    expect(onstop).toHaveBeenCalledOnce();
  });

  it("ignores the secondary button and a press while the page is hidden", async () => {
    const { north, onstart } = setup();
    await down(north, 1, 2);
    hidden = true;
    await down(north, 1);
    expect(onstart).not.toHaveBeenCalled();
  });

  it.each([" ", "Enter"])("holds with %j and ignores key repeat", async (key) => {
    const { north, onstart, onstop } = setup();
    north.focus();
    expect(await fireEvent.keyDown(north, { key })).toBe(false);
    await fireEvent.keyDown(north, { key, repeat: true });
    await fireEvent.keyDown(north, { key, repeat: true });
    expect(onstart).toHaveBeenCalledExactlyOnceWith("north");
    expect(onstop).not.toHaveBeenCalled();
    await fireEvent.keyUp(north, { key });
    expect(onstop).toHaveBeenCalledOnce();
  });

  it("moves with arrow keys and ignores another key's release", async () => {
    const { north, onstart, onstop } = setup();
    await fireEvent.keyDown(north, { key: "ArrowLeft" });
    await fireEvent.keyDown(north, { key: "ArrowRight" });
    await fireEvent.keyUp(north, { key: "ArrowRight" });
    expect(onstart).toHaveBeenCalledExactlyOnceWith("west");
    expect(onstop).not.toHaveBeenCalled();
    await fireEvent.keyUp(window, { key: "ArrowLeft" });
    expect(onstop).toHaveBeenCalledOnce();
  });

  it("suppresses the long-press menu and shows why it is disabled", async () => {
    const { north, view } = setup({ disabledReason: "Not connected" });
    expect(await fireEvent.contextMenu(north)).toBe(false);
    expect(view.getByText("Not connected").id).toBe(north.getAttribute("aria-describedby"));
  });
});
