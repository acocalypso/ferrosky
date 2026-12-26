// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { beforeEach, describe, expect, it } from "vitest";
import type { ServerEvent } from "$core/events";
import { dismissToast } from "$ui";
import { toasts } from "$ui/toast.svelte";
import { alertFor, raise, resetAlerts } from "./alerts";

const event = (topic: string, data: Record<string, unknown>) =>
  ({ seq: 1, at: "", topic, data }) as unknown as ServerEvent;
const lost = { key: "lost", text: "Lost", tone: "danger" as const };

beforeEach(() => {
  resetAlerts();
  toasts.items = [];
});

describe("alerts", () => {
  it("counts repeats in one toast", () => {
    raise(lost, 0);
    raise(lost, 1);
    raise(lost, 2);
    expect(toasts.items.map((t) => t.text)).toEqual(["Lost (×3)"]);
  });

  it("stays quiet for a while after a dismissal", () => {
    raise(lost, 0);
    dismissToast(toasts.items[0]!.id);
    raise(lost, 10_000);
    expect(toasts.items).toHaveLength(0);
    raise(lost, 50_000);
    expect(toasts.items).toHaveLength(1);
  });

  it("shows at most four at once", () => {
    for (let i = 0; i < 9; i++) raise({ ...lost, key: `k${i}`, text: `t${i}` }, i);
    expect(toasts.items.map((t) => t.text)).toEqual(["t5", "t6", "t7", "t8"]);
  });

  it("ignores what needs no attention", () => {
    expect(alertFor(event("job.finished", { state: "succeeded" }))).toBeNull();
    expect(alertFor(event("job.finished", { state: "cancelled" }))).toBeNull();
    expect(alertFor(event("device.disconnected", { kind: "mount", reason: "user" }))).toBeNull();
    expect(alertFor(event("guider.alert", { severity: "info", title: "x", code: 1 }))).toBeNull();
  });

  it("names the device and the job", () => {
    expect(alertFor(event("device.disconnected", { kind: "guideCamera", reason: "lost" }))?.text).toContain(
      "guide camera",
    );
    expect(
      alertFor(event("job.finished", { state: "failed", kind: "mount.slew", error: { status: 502, detail: "no" } }))
        ?.text,
    ).toBe("Slewing failed: no");
  });
});
