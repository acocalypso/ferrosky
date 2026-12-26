// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/svelte";
import { tick } from "svelte";
import { afterEach, describe, expect, it, vi } from "vitest";
import { confirm } from "./confirm";
import Segmented from "./Segmented.svelte";
import Select from "./Select.svelte";
import TestHost from "./TestHost.svelte";

afterEach(() => {
  cleanup();
  document.body.innerHTML = "";
});

describe("Button", () => {
  it("does nothing while busy", async () => {
    const onclick = vi.fn();
    render(TestHost, { kind: "button", busy: true, onclick });
    const button = screen.getByRole("button", { name: "Park" });
    await fireEvent.click(button);
    expect(button.getAttribute("aria-busy")).toBe("true");
    expect(button.getAttribute("aria-disabled")).toBe("true");
    expect(onclick).not.toHaveBeenCalled();
  });

  it("stays focusable and shows its disabled reason on tap", async () => {
    const onclick = vi.fn();
    render(TestHost, { kind: "button", disabledReason: "Connect the mount", onclick });
    const button = screen.getByRole("button", { name: "Park" }) as HTMLButtonElement;
    const reason = screen.getByRole("tooltip");
    expect(button.disabled).toBe(false);
    expect(button.getAttribute("aria-describedby")).toBe(reason.id);
    expect(reason.className).toContain("sr-only");
    await fireEvent.click(button);
    expect(reason.className).toContain("bubble");
    await fireEvent.keyDown(button, { key: "Escape" });
    expect(reason.className).toContain("sr-only");
    expect(onclick).not.toHaveBeenCalled();
  });

  it("keeps the reason through the scroll that focusing caused, then closes on scroll", async () => {
    render(TestHost, { kind: "button", disabledReason: "Connect the mount" });
    const reason = screen.getByRole("tooltip");
    await fireEvent.click(screen.getByRole("button", { name: "Park" }));
    await fireEvent.scroll(document);
    expect(reason.className).toContain("bubble");
    await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    await fireEvent.scroll(document);
    expect(reason.className).toContain("sr-only");
  });
});

describe("Dialog", () => {
  async function opened(extra: { busy?: boolean; onclose?: () => void } = {}) {
    render(TestHost, { kind: "dialog", ...extra });
    const opener = screen.getByRole("button", { name: "Open" });
    opener.focus();
    await fireEvent.click(opener);
    await tick();
    const dialog = document.querySelector("dialog") as HTMLDialogElement;
    expect(dialog.open).toBe(true);
    return { opener, dialog };
  }

  it("closes on Escape and returns focus", async () => {
    const onclose = vi.fn();
    const { opener, dialog } = await opened({ onclose });
    await waitFor(() => expect(dialog.contains(document.activeElement)).toBe(true));
    await fireEvent.keyDown(dialog, { key: "Escape" });
    await waitFor(() => expect(dialog.open).toBe(false));
    expect(onclose).toHaveBeenCalledOnce();
    expect(document.activeElement).toBe(opener);
  });

  it("stays open while busy", async () => {
    const { dialog } = await opened({ busy: true });
    await fireEvent.keyDown(dialog, { key: "Escape" });
    await fireEvent(dialog, new Event("cancel", { cancelable: true }));
    await fireEvent.click(dialog);
    await fireEvent.click(screen.getByRole("button", { name: "Close" }));
    expect(dialog.open).toBe(true);
  });
});

describe("confirm()", () => {
  const options = {
    title: "Delete?",
    message: "Gone forever",
    confirmLabel: "Delete",
    cancelLabel: "Keep",
    closeLabel: "Close",
    danger: true,
  };

  it.each([
    ["Delete", true],
    ["Keep", false],
    ["Close", false],
  ])("resolves for %s", async (name, expected) => {
    const answer = confirm(options);
    await tick();
    await fireEvent.click(screen.getByRole("button", { name }));
    await expect(answer).resolves.toBe(expected);
    await waitFor(() => expect(document.querySelector("dialog")).toBeNull());
  });

  it("focuses cancel, treats Escape as no and does not stack", async () => {
    const opener = document.body.appendChild(document.createElement("button"));
    opener.focus();
    const answer = confirm(options);
    await expect(confirm(options)).resolves.toBe(false);
    await waitFor(() => expect(document.activeElement?.textContent?.trim()).toBe("Keep"));
    await fireEvent.keyDown(document.activeElement as Element, { key: "Escape" });
    await expect(answer).resolves.toBe(false);
    await waitFor(() => expect(document.activeElement).toBe(opener));
  });
});

describe("keyboard", () => {
  it("Tabs move with arrows, skip disabled tabs and wrap", async () => {
    const onchange = vi.fn();
    render(TestHost, { kind: "tabs", onchange });
    const tab = (name: string) => screen.getByRole("tab", { name });
    await fireEvent.keyDown(tab("A"), { key: "ArrowRight" });
    expect(tab("C").getAttribute("aria-selected")).toBe("true");
    expect(document.activeElement).toBe(tab("C"));
    expect(tab("A").tabIndex).toBe(-1);
    expect(screen.getByRole("tabpanel").textContent).toContain("Panel c");
    await fireEvent.keyDown(tab("C"), { key: "ArrowRight" });
    await fireEvent.keyDown(tab("A"), { key: "End" });
    expect(onchange.mock.calls).toEqual([["c"], ["a"], ["c"]]);
  });

  it("Segmented is a radio group driven by arrows", async () => {
    const onchange = vi.fn();
    render(Segmented, {
      label: "Frame",
      value: "l",
      onchange,
      options: [
        { value: "l", label: "Light" },
        { value: "d", label: "Dark" },
      ],
    });
    const radio = (name: string) => screen.getByRole("radio", { name });
    expect(radio("Light").tabIndex).toBe(0);
    await fireEvent.keyDown(radio("Light"), { key: "ArrowLeft" });
    expect(radio("Dark").getAttribute("aria-checked")).toBe("true");
    expect(document.activeElement).toBe(radio("Dark"));
    expect(onchange).toHaveBeenCalledExactlyOnceWith("d");
  });

  it("Select opens a list, focuses the choice and returns focus", async () => {
    const onchange = vi.fn();
    render(Select, {
      label: "Filter",
      value: "l",
      placeholder: "Choose",
      closeLabel: "Close",
      emptyText: "None",
      onchange,
      options: [
        { value: "l", label: "Lum" },
        { value: "r", label: "Red" },
      ],
    });
    const trigger = screen.getByRole("button", { name: "Filter Lum" });
    trigger.focus();
    await fireEvent.click(trigger);
    await waitFor(() =>
      expect(document.activeElement).toBe(screen.getByRole("option", { name: "Lum" })),
    );
    await fireEvent.keyDown(document.activeElement as Element, { key: "ArrowDown" });
    await fireEvent.click(document.activeElement as Element);
    expect(onchange).toHaveBeenCalledExactlyOnceWith("r");
    await waitFor(() => expect(document.activeElement).toBe(trigger));
  });
});
