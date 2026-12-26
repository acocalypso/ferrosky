// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/svelte";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { session } from "$core/session.svelte";
import { fakeFetch, fakeSocket, json } from "$core/testing";
import { stop } from "./stop.svelte";
import StopControl from "./StopControl.svelte";

const step = (name: string, status: string, message = "") => ({ step: name, status, message });
const job = (state: string, extra: Record<string, unknown> = {}) => ({
  id: "j",
  kind: "observatory.stop",
  state,
  progress: {},
  resources: [],
  createdAt: "",
  ...extra,
});

async function signIn(scope: "read" | "control", stopAnswer: () => Response | Promise<Response>) {
  fakeSocket();
  const calls = fakeFetch(({ path }) => {
    if (path === "/observatory/stop") return stopAnswer();
    if (path === "/system/info") return json({ apiVersion: "1.0.0", instance: { name: "a" } });
    if (path === "/system/capabilities") return json({});
    if (path === "/system/principal") return json({ scope });
    return json({});
  });
  await session.refresh();
  return calls;
}

const button = () => screen.getByRole("button", { name: "STOP" });

beforeEach(() => stop.dismiss());
afterEach(async () => {
  cleanup();
  await session.logout();
  vi.unstubAllGlobals();
});

describe("stop", () => {
  it("shows pending, sends once and reports what was stopped", async () => {
    let answer: (response: Response) => void = () => {};
    const calls = await signIn("control", () => new Promise((resolve) => (answer = resolve)));
    render(StopControl);
    await fireEvent.click(button());
    await fireEvent.click(button());
    expect(button().getAttribute("aria-busy")).toBe("true");
    expect(screen.getByRole("status").textContent).toContain("Stopping everything");
    answer(json(job("succeeded", { result: { steps: [step("stop_mount", "done"), step("stop_dome", "skipped")] } })));
    await waitFor(() => expect(screen.getByRole("status").textContent).toContain("Everything is stopped"));
    expect(screen.getByRole("status").textContent).toContain("Stopped: mount");
    expect(calls.filter((c) => c.path === "/observatory/stop")).toHaveLength(1);
  });

  it("allows an explicit retry after a stalled stop and ignores the earlier response", async () => {
    let finish!: (response: Response) => void;
    const stalled = new Promise<Response>((resolve) => (finish = resolve));
    let presses = 0;
    await signIn("control", () => (++presses === 1 ? stalled : json(job("failed"))));
    vi.useFakeTimers();
    try {
      render(StopControl);
      await fireEvent.click(button());
      await vi.advanceTimersByTimeAsync(3000);
      expect(presses).toBe(1);
      expect(screen.getByRole("status").textContent).toContain("press STOP again");
      await fireEvent.click(button());
      await vi.advanceTimersByTimeAsync(0);
      expect(presses).toBe(2);
      expect(stop.phase).toBe("failed");
      finish(json(job("succeeded")));
      await vi.advanceTimersByTimeAsync(0);
      expect(stop.phase).toBe("failed");
    } finally {
      vi.useRealTimers();
    }
  });

  it("names every device that failed", async () => {
    await signIn("control", () =>
      json(
        job("failed", {
          error: {
            status: 502,
            detail: "not every step succeeded",
            steps: [step("stop_mount", "failed", "timeout"), step("stop_focuser", "done")],
          },
        }),
      ),
    );
    render(StopControl);
    await fireEvent.click(button());
    const outcome = await screen.findByRole("alert");
    await waitFor(() => expect(outcome.textContent).toContain("mount: timeout"));
    expect(outcome.textContent).toContain("Stopped: focuser");
  });

  it("never reports a failed request as stopped, and can be pressed again", async () => {
    await signIn("control", () => Promise.reject(new TypeError("down")));
    render(StopControl);
    await fireEvent.click(button());
    await waitFor(() => expect(stop.phase).toBe("failed"));
    expect(screen.queryByText("Everything is stopped.")).toBeNull();
    expect(button().getAttribute("aria-disabled")).toBeNull();
  });

  it("explains itself to a read-only token and sends nothing", async () => {
    const calls = await signIn("read", () => json(job("succeeded")));
    render(StopControl);
    await fireEvent.click(button());
    expect(button().getAttribute("aria-disabled")).toBe("true");
    expect(screen.getByRole("tooltip").textContent).toContain("read access only");
    expect(calls.some((c) => c.path === "/observatory/stop")).toBe(false);
  });
});
