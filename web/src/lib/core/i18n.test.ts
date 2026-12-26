// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { afterEach, describe, expect, it, vi } from "vitest";
import { ApiProblem } from "./api";
import { detectLocale, locale, problemText, setLocale, t } from "./i18n.svelte";

const files = import.meta.glob<Record<string, string>>("../../locales/*/*.json", { eager: true, import: "default" });

afterEach(async () => {
  await setLocale("en");
  localStorage.clear();
  vi.restoreAllMocks();
});

describe("locales", () => {
  it("have equal key sets in en and de, prefixed by the file name", () => {
    const names = (lang: string) =>
      Object.keys(files).filter((p) => p.includes(`/${lang}/`)).map((p) => p.split("/").at(-1) as string);
    expect(names("de").sort()).toEqual(names("en").sort());
    for (const name of names("en")) {
      const en = files[`../../locales/en/${name}`] ?? {};
      const de = files[`../../locales/de/${name}`] ?? {};
      expect(Object.keys(de).sort(), name).toEqual(Object.keys(en).sort());
      const area = name.replace(".json", ".");
      expect(Object.keys(en).filter((k) => !k.startsWith(area)), name).toEqual([]);
    }
  });

  it("translates, falls back and replaces placeholders", async () => {
    vi.spyOn(console, "warn").mockImplementation(() => {});
    expect(t("core.error.pairing-rate-limited", { seconds: "7" })).toContain("7 s");
    await setLocale("de");
    expect(locale.current).toBe("de");
    expect(t("core.device.mount")).toBe("Montierung");
    expect(t("core.missing")).toBe("core.missing");
    expect(t("core.missing", { count: 2 })).toBe("core.missing");
  });

  it("picks storage, then the browser, then English", () => {
    vi.spyOn(navigator, "languages", "get").mockReturnValue(["fr", "de-CH"]);
    localStorage.clear();
    expect(detectLocale()).toBe("de");
    localStorage.setItem("ferrosky.locale", "en");
    expect(detectLocale()).toBe("en");
    localStorage.clear();
    vi.spyOn(navigator, "languages", "get").mockReturnValue(["fr"]);
    expect(detectLocale()).toBe("en");
  });

  it("explains problems", async () => {
    await setLocale("de");
    const device = new ApiProblem(409, { reason: "no-device-connected", args: { device: "mount" } });
    expect(problemText(device)).toBe("Nicht verbunden: Montierung.");
    // Unknown reason or a missing argument: the daemon's detail.
    expect(problemText(new ApiProblem(409, { reason: "new-one", detail: "d" }))).toBe("d");
    expect(problemText(new ApiProblem(409, { reason: "resource-busy", detail: "d" }))).toBe("d");
    expect(problemText(new ApiProblem(502))).toContain("502");
    expect(problemText(new Error("x"))).toBe("Etwas ist schiefgelaufen.");
  });
});
