// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { describe, expect, it } from "vitest";
import {
  diskFor,
  diskLevel,
  filesRoute,
  history,
  shownToken,
  type EventFrame,
} from "./logic";

const GIB = 1024 ** 3;
describe("shownToken", () => {
  it("shows the device of a signed-in token and every other name as it is", () => {
    expect(shownToken(`pair-${"0a".repeat(16)}-Browser (Windows)`)).toBe("Browser (Windows)");
    expect(shownToken("pair-programming")).toBe("pair-programming");
    expect(shownToken(`pair-${"0a".repeat(16)}-`)).toBe(`pair-${"0a".repeat(16)}-`);
    expect(shownToken("admin")).toBe("admin");
  });
});

const disk = (mountPoint: string, free = 100) => ({
  mountPoint,
  totalBytes: 500 * GIB,
  availableBytes: free * GIB,
});

describe("disks", () => {
  it("warns below 20 GiB and alarms below 5 GiB", () => {
    expect(diskLevel(disk("/", 20))).toBe("ok");
    expect(diskLevel(disk("/", 19))).toBe("warning");
    expect(diskLevel(disk("/", 4))).toBe("danger");
  });

  it("picks the longest mount point of a path", () => {
    const unix = [disk("/"), disk("/mnt/usb"), disk("/mnt/us")];
    expect(diskFor("/mnt/usb/images", unix)?.mountPoint).toBe("/mnt/usb");
    expect(diskFor("/home/a", unix)?.mountPoint).toBe("/");
    expect(diskFor("d:\\astro\\lights", [disk("C:\\"), disk("D:\\")])?.mountPoint).toBe("D:\\");
    expect(diskFor(undefined, unix)).toBeUndefined();
  });
});

const event = (seq: number, topic: string, data: Record<string, unknown>): EventFrame => ({
  seq,
  topic,
  data,
  at: "2026-12-22T00:00:00Z",
});

describe("history", () => {
  it("keeps what matters, newest first", () => {
    const entries = history([
      event(1, "job.finished", { state: "succeeded", kind: "camera.capture" }),
      event(2, "job.finished", { state: "failed", kind: "mount.slew", error: { status: 500 } }),
      event(3, "device.disconnected", { kind: "camera", reason: "user" }),
      event(4, "device.disconnected", { kind: "camera", reason: "lost" }),
      event(5, "guider.alert", { severity: "info", title: "x" }),
      event(6, "sequence.state", { status: "running" }),
    ]);
    expect(entries.map((e) => [e.seq, e.kind])).toEqual([
      [4, "lost"],
      [2, "jobFailed"],
    ]);
  });

  it("reports unsafe once per change, in any arrival order", () => {
    const reading = (seq: number, safe: boolean) => event(seq, "safety.changed", { status: { safe } });
    const entries = history([reading(3, false), reading(1, false), reading(4, true), reading(5, false)]);
    expect(entries.map((e) => e.seq)).toEqual([5, 1]);
  });
});

describe("routes and times", () => {
  it("escapes folder and file names", () => {
    expect(filesRoute("lights", "M 31/a#b", "x?.fits")).toBe("/system/files/lights/M%2031/a%23b?file=x%3F.fits");
  });
});
