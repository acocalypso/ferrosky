// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setLocale } from "$core/i18n.svelte";
import { alertTexts, findingText } from "./texts";

const finding = (code: string, parameters: Record<string, unknown> = {}) => ({ code, parameters, message: "daemon" });

beforeEach(async () => {
  vi.spyOn(console, "warn").mockImplementation(() => {});
  await setLocale("de");
});

afterEach(async () => {
  await setLocale("en");
  localStorage.clear();
  vi.restoreAllMocks();
});

describe("findingText", () => {
  it("translates with the daemon's decimals and the words of the parameters", () => {
    expect(findingText(finding("camera.defocused", { hfdPx: 5, hfdArcsec: 12.34 }))).toEqual({
      text: "Die Leitsterne sind groß (HFD 5,0 px, 12,3″): Fokussiere die Guidekamera.",
      english: false,
    });
    expect(findingText(finding("drift.seeing", { rmsArcsec: 0.987, level: "average" })).text).toContain("0,99″ RMS (mittel)");
    expect(findingText(finding("coach.interrupted", { reason: "slew" })).text).toContain("(Schwenk)");
    expect(findingText(finding("coach.interrupted", { reason: "new" })).text).toContain("(new)");
  });

  it("picks the periodic error variant", () => {
    const base = { amplitudeArcsec: 4.5, maxRateArcsecPerSec: 0.0123 };
    const learned = findingText(
      finding("drift.periodicError", { ...base, learned: true, periodSeconds: 478.6, wormTeeth: 180, predicting: true }),
    ).text;
    expect(learned).toContain("478,6 s (180 Zähne), gelernt");
    expect(learned).toContain("vorab korrigiert; maximale Rate 0,012″/s");
    const bare = findingText(
      finding("drift.periodicError", { ...base, learned: true, periodSeconds: 478, wormTeeth: null, predicting: false }),
    ).text;
    expect(bare).not.toContain("Zähne");
    expect(bare).not.toContain("vorab");
    expect(findingText(finding("drift.periodicError", { ...base, periodSeconds: 478.6 })).text).toContain("479 s");
    expect(findingText(finding("drift.periodicError", { ...base, periodSeconds: null })).text).toContain("länger als die Messung");
  });

  it("picks the backlash variant", () => {
    const p = { ms: 1200, largeMoveMs: 2000, arcsec: 3 };
    const text = (extra: Record<string, unknown>) => findingText(finding("response.decBacklash", { ...p, ...extra })).text;
    expect(text({ playModel: true, playReason: "soft" })).toContain("vorherigen Bewegung");
    expect(text({ playModel: true, playReason: "large" })).toContain("ist groß");
    expect(text({ playModelNeedsPredictive: true })).toContain("Predictive");
    expect(text({})).toContain("(3,0″)");
  });

  it("keeps the daemon's English for unknown codes and missing values", () => {
    const fallback = { text: "daemon", english: true };
    expect(findingText(finding("new.code"))).toEqual(fallback);
    expect(findingText(finding("constructor"))).toEqual(fallback);
    expect(findingText(finding("drift.minMove", { raPx: 0.2 }))).toEqual(fallback);
    expect(findingText(finding("camera.snrLow", { snr: null, noiseArcsec: 1 }))).toEqual(fallback);
  });
});

describe("alertTexts", () => {
  const alert = {
    at: "2026-12-23T00:00:00Z",
    code: 100,
    codeName: "StarLost",
    severity: "warning" as const,
    title: "Guide star lost",
    explanation: "e",
    fix: "f",
  };

  it("translates a known alert", () => {
    const texts = alertTexts(alert);
    expect(texts.title).toEqual({ text: "Leitstern verloren", english: false });
    expect(texts.explanation?.english).toBe(false);
    expect(texts.fix?.text).toContain("Tau");
    expect(alertTexts({ ...alert, fix: null }).fix).toBeNull();
  });

  it("keeps unknown and provider alerts as sent", () => {
    for (const codeName of ["Other", null]) {
      const texts = alertTexts({ ...alert, codeName });
      expect(texts.title).toEqual({ text: "Guide star lost", english: true });
      expect(texts.explanation).toEqual({ text: "e", english: true });
    }
  });
});
