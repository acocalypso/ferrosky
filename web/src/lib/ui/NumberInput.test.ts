// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { cleanup, fireEvent, render } from "@testing-library/svelte";
import { afterEach, describe, expect, it, vi } from "vitest";
import NumberInput from "./NumberInput.svelte";
import { parseNumber } from "./number";
import TestHost from "./TestHost.svelte";

afterEach(cleanup);

function setup(extra: Record<string, unknown> = {}) {
  const onchange = vi.fn();
  const props = { label: "Exposure", value: 2, invalidText: "Not a number", onchange, ...extra };
  const view = render(NumberInput, props);
  const input = view.getByLabelText("Exposure") as HTMLInputElement;
  const type = (value: string) => fireEvent.input(input, { target: { value } });
  return { view, props, input, type, onchange };
}

describe("parseNumber", () => {
  it.each([
    ["1,5", 1.5],
    ["1.5", 1.5],
    ["-10", -10],
    [" ,5 ", 0.5],
    ["1.234,5", null],
    ["12a", null],
    ["", null],
    ["1e3", null],
  ])("%j", (text, value) => expect(parseNumber(text)).toBe(value));
});

describe("NumberInput", () => {
  it("commits a decimal comma on blur, not while typing", async () => {
    const { input, type, onchange } = setup();
    await type("3,5");
    expect(onchange).not.toHaveBeenCalled();
    await fireEvent.blur(input);
    expect(onchange).toHaveBeenCalledExactlyOnceWith(3.5);
  });

  it("commits on Enter once", async () => {
    const { input, type, onchange } = setup();
    await type("4");
    await fireEvent.keyDown(input, { key: "Enter" });
    await fireEvent.blur(input);
    expect(onchange).toHaveBeenCalledExactlyOnceWith(4);
  });

  it("keeps what the user types when the value changes, and follows it otherwise", async () => {
    const { view, props, input, type } = setup();
    await view.rerender({ ...props, value: 7 });
    expect(input.value).toBe("7");
    await type("12");
    await view.rerender({ ...props, value: 9 });
    expect(input.value).toBe("12");
  });

  it("reverts on Escape and does not let a dialog close", async () => {
    const { input, type, onchange } = setup();
    await type("55");
    expect(await fireEvent.keyDown(input, { key: "Escape" })).toBe(false);
    expect(input.value).toBe("2");
    await fireEvent.blur(input);
    expect(onchange).not.toHaveBeenCalled();
  });

  it("reports invalid and out of range text and keeps it", async () => {
    const { view, input, type, onchange } = setup({ min: 0, max: 10, rangeText: "0 to 10" });
    await type("abc");
    await fireEvent.blur(input);
    expect(view.getByRole("alert").textContent).toContain("Not a number");
    expect(input.getAttribute("aria-invalid")).toBe("true");
    await type("11");
    await fireEvent.blur(input);
    const alert = view.getByRole("alert");
    expect(alert.textContent).toContain("0 to 10");
    expect(input.getAttribute("aria-describedby")).toContain(alert.id);
    expect(input.value).toBe("11");
    expect(onchange).not.toHaveBeenCalled();
  });

  it("ignores the wheel and wires unit, help and label", async () => {
    const { view, input, onchange } = setup({ unit: "s", help: "Per frame" });
    await fireEvent.wheel(input, { deltaY: 100 });
    expect(input.type).toBe("text");
    expect(input.value).toBe("2");
    expect(onchange).not.toHaveBeenCalled();
    const described = input.getAttribute("aria-describedby")?.split(" ") ?? [];
    expect(described).toContain(view.getByText("s").id);
    expect(view.container.querySelector(`#${described[1]}`)?.textContent).toBe("Per frame");
  });

  it("shows the configured decimal separator", () => {
    expect(setup({ value: 1.5, decimals: 2, decimalSeparator: "," }).input.value).toBe("1,50");
  });
});

describe("whole numbers", () => {
  it("rounds to the shown decimals, so the field and the value agree", async () => {
    const { input, type, onchange } = setup({ decimals: 0 });
    await type("2,6");
    await fireEvent.blur(input);
    expect(onchange).toHaveBeenCalledExactlyOnceWith(3);
    expect(input.value).toBe("3");
  });
});

describe("a refused number", () => {
  it("keeps the primary button from sending the value from before", async () => {
    const onclick = vi.fn();
    const view = render(TestHost, { kind: "number", onclick });
    const input = view.getByLabelText("Exposure") as HTMLInputElement;
    const start = view.getByRole("button", { name: "Start" });
    await fireEvent.input(input, { target: { value: "99" } });
    await fireEvent.blur(input);
    await fireEvent.click(start);
    expect(onclick).not.toHaveBeenCalled();
    expect(view.container.querySelector("details")?.open).toBe(true);
    expect(document.activeElement).toBe(input);
    await fireEvent.input(input, { target: { value: "5" } });
    await fireEvent.blur(input);
    await fireEvent.click(start);
    expect(onclick).toHaveBeenCalledOnce();
  });
});
