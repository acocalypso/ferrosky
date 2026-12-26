// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { render } from "@testing-library/svelte";
import { afterEach, expect, it, vi } from "vitest";
import ImageView from "./ImageView.svelte";
import { pageSeparator } from "./number";

afterEach(() => vi.unstubAllGlobals());

it("keeps the shown bitmap open until the next one is decoded", async () => {
  vi.stubGlobal("ResizeObserver", class {
    observe() {}
    unobserve() {}
    disconnect() {}
  });
  const pending: ((bitmap: unknown) => void)[] = [];
  vi.stubGlobal("createImageBitmap", () => new Promise((resolve) => pending.push(resolve)));
  const bitmap = () => ({ width: 4, height: 4, close: vi.fn() });
  const props = {
    label: "image",
    labels: { zoomIn: "in", zoomOut: "out", fit: "fit", actualSize: "1:1" },
    emptyText: "empty",
    errorText: "error",
  };
  const settle = () => new Promise((resolve) => setTimeout(resolve));

  const view = render(ImageView, { ...props, source: new Blob(["a"]) });
  const first = bitmap();
  pending[0]?.(first);
  await settle();
  await view.rerender({ ...props, source: new Blob(["b"]) });
  expect(first.close).not.toHaveBeenCalled();
  const second = bitmap();
  pending[1]?.(second);
  await settle();
  expect(first.close).toHaveBeenCalledOnce();
  expect(second.close).not.toHaveBeenCalled();
  view.unmount();
  expect(second.close).toHaveBeenCalledOnce();
});

it("takes the decimal separator from the page language", () => {
  document.documentElement.lang = "de";
  expect(pageSeparator()).toBe(",");
  document.documentElement.lang = "en";
  expect(pageSeparator()).toBe(".");
});
