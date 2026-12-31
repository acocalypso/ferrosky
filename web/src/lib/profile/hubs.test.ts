// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { describe, expect, it } from "vitest";
import de from "../../locales/de/profile.json";
import en from "../../locales/en/profile.json";
import { free, HUB_KINDS, newHub, SENSORS, withMinSafe, withoutMember, withSource, type Hub, type Known } from "./hubs";

const weather: Hub = {
  id: "weather-1",
  name: "Sky",
  kind: "weather",
  members: ["a", "b"],
  sensorSources: { humidity: "a", temperature: "b" },
};

describe("combined devices", () => {
  it("start with one member and a free id", () => {
    const first = newHub([], "weather", "Sky", "a");
    expect(first).toEqual({ id: "weather-1", name: "Sky", kind: "weather", members: ["a"] });
    expect(newHub([first], "weather", "Sky", "a").id).toBe("weather-2");
  });

  it("lose the rules of a member that leaves", () => {
    expect(withoutMember(weather, "a")).toEqual({ ...weather, members: ["b"], sensorSources: { temperature: "b" } });
    const safety: Hub = { id: "s", name: "S", kind: "safetyMonitor", members: ["a", "b"], minSafe: 2 };
    expect(withoutMember(safety, "a")).toEqual({ id: "s", name: "S", kind: "safetyMonitor", members: ["b"] });
  });

  it("store only rules that differ from the usual", () => {
    const once = withSource(weather, "humidity", "");
    expect(withSource(once, "temperature", "")).not.toHaveProperty("sensorSources");
    expect(withMinSafe({ ...weather, minSafe: 1 }, null)).not.toHaveProperty("minSafe");
  });

  it("offer neither members nor other combined devices", () => {
    const device = (id: string) => ({ id }) as Known["weather"][number];
    const known = { weather: [device("a"), device("b"), device("hub:x")] } as Known;
    expect(free(known, "weather", ["a"]).map((it) => it.id)).toEqual(["b"]);
    expect(free(undefined, "weather")).toEqual([]);
  });

  it("have every text", () => {
    for (const key of [...HUB_KINDS.map((it) => it.name), ...SENSORS.map(([, name]) => name)]) {
      expect(de, key).toHaveProperty([key]);
      expect(en, key).toHaveProperty([key]);
    }
  });
});
