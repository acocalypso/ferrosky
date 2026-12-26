// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

/* Coach findings and guider alerts in the user's language, from the daemon's stable codes. */
import type { Schemas } from "$core/api";
import { formatNumber } from "$core/format";
import { locale, t } from "$core/i18n.svelte";

/** A text to show. `english` marks the daemon's own text (set `lang="en"`). */
export type Text = { text: string; english: boolean };

/** Minimum and maximum decimals, as in the daemon's number formats. */
type Format = readonly [number, number];
type Params = Record<string, unknown>;

const AUTO: Format = [0, 2]; // "0.##"
const INT: Format = [0, 0]; // "0"
const ONE: Format = [1, 1]; // "0.0"
const UP_TO_ONE: Format = [0, 1]; // "0.#"
const RATE: Format = [0, 3]; // "0.###"

const BACKLASH = { ms: INT, largeMoveMs: INT };
const AXIS_RATIO = { axis: AUTO, ratio: AUTO };

/** The parameters each text needs; the key is the finding code, plus the variant. */
const FINDINGS: Record<string, Record<string, Format>> = {
  "coach.busy": {},
  "coach.notConnected": {},
  "coach.nearPole": { declinationDeg: UP_TO_ONE, maxDeclinationDeg: INT },
  "coach.noStar": {},
  "coach.noCalibration": {},
  "coach.calibrationFailed": {},
  "coach.starLost": {},
  "coach.noPulseOutput": {},
  "coach.interrupted": { reason: AUTO },
  "coach.cameraError": {},
  "coach.internal": {},
  "camera.recommendation": { exposureSeconds: AUTO, gain: AUTO, jitterArcsec: AUTO, snr: INT, stars: AUTO },
  "camera.good": { snr: INT, jitterArcsec: AUTO },
  "camera.noFeasible": { reason: AUTO },
  "camera.snrLow": { snr: INT, noiseArcsec: AUTO },
  "camera.saturated": { exposureSeconds: AUTO, gain: AUTO },
  "camera.defocused": { hfdPx: ONE, hfdArcsec: ONE },
  "camera.fewStars": { stars: AUTO },
  "camera.noDarks": {},
  "drift.seeing": { rmsArcsec: AUTO, level: AUTO },
  "drift.minMove": { raPx: AUTO, decPx: AUTO },
  "drift.periodicError.learned": { amplitudeArcsec: AUTO, periodSeconds: ONE, maxRateArcsecPerSec: RATE },
  "drift.periodicError.period": { amplitudeArcsec: AUTO, periodSeconds: INT, maxRateArcsecPerSec: RATE },
  "drift.periodicError.noPeriod": { amplitudeArcsec: AUTO, maxRateArcsecPerSec: RATE },
  "drift.exposureLimit": { seconds: ONE, currentSeconds: ONE },
  "drift.polarAlignment": { arcmin: ONE, driftArcsecPerMin: AUTO },
  "drift.wind": { gustPercent: UP_TO_ONE },
  "drift.decGuideMode": { driftArcsecPerMin: AUTO, backlashMs: INT, mode: AUTO },
  "response.decBacklash.soft": BACKLASH,
  "response.decBacklash.large": BACKLASH,
  "response.decBacklash.needsPredictive": { ...BACKLASH, arcsec: ONE },
  "response.decBacklash.plain": { ...BACKLASH, arcsec: ONE },
  "response.minPulse": { axis: AUTO, ms: INT },
  "response.asymmetry": AXIS_RATIO,
  "response.rateMismatch": AXIS_RATIO,
  "response.good": {},
  "trials.winner": { id: AUTO, rmsArcsec: AUTO, baselineRmsArcsec: AUTO, improvementPercent: INT },
  "trials.noImprovement": { rmsArcsec: AUTO },
  "trials.nothingToTry": { rmsArcsec: AUTO },
  "trials.conditionsChanged": { changePercent: INT },
  "report.seeingLimited": { seeingArcsec: AUTO, guidedArcsec: AUTO },
  "report.mountLimited": { mountArcsec: AUTO, guidedArcsec: AUTO },
  "report.noImagingScale": {},
  "hint.raOscillation": { index: AUTO },
  "hint.raSluggish": { index: AUTO, rmsRaArcsec: AUTO },
  "hint.pulseLimited": { percent: INT, axis: AUTO },
  "hint.lowSnr": { snr: INT },
  "hint.decDrift": { driftArcsecPerMin: AUTO, arcmin: ONE },
  "hint.seeingBound": { rmsArcsec: AUTO },
  "hint.longExposure": { exposureSeconds: AUTO, suggestedSeconds: AUTO },
};

/** Parameters whose string values are words with a translation. */
const WORDS = new Set(["level", "axis", "mode", "reason"]);

/** The translation of `key`, or undefined when there is none. */
function known(key: string, args: Record<string, string> = {}): string | undefined {
  const text = t(key, args);
  return text === key ? undefined : text;
}

function number(value: number, [min, max]: Format): string {
  if (min === max) return formatNumber(value, min);
  if (max === 2) return formatNumber(value);
  return new Intl.NumberFormat(locale.current, { maximumFractionDigits: max }).format(value);
}

function param(name: string, value: unknown, format: Format): string | undefined {
  if (typeof value === "number") return number(value, format);
  if (typeof value !== "string") return undefined;
  return (WORDS.has(name) ? known(`guiding.value.${name}.${value}`) : undefined) ?? value;
}

/** The variant of codes with several texts. */
function variant(code: string, p: Params): string {
  if (code === "drift.periodicError") {
    if (p.learned === true) return `${code}.learned`;
    return p.periodSeconds != null ? `${code}.period` : `${code}.noPeriod`;
  }
  if (code === "response.decBacklash") {
    if (p.playModel === true) return `${code}.${p.playReason === "soft" ? "soft" : "large"}`;
    return `${code}.${p.playModelNeedsPredictive === true ? "needsPredictive" : "plain"}`;
  }
  return code;
}

/** The text of a finding; the daemon's English message for unknown codes or missing values. */
export function findingText(finding: Pick<Schemas["CoachFindingDto"], "code" | "parameters" | "message">): Text {
  const fallback = { text: finding.message, english: true };
  const p: Params = finding.parameters ?? {};
  const key = variant(finding.code, p);
  const spec = Object.hasOwn(FINDINGS, key) ? FINDINGS[key] : undefined;
  if (!spec) return fallback;
  const args: Record<string, string> = {};
  for (const [name, format] of Object.entries(spec)) {
    const value = param(name, p[name], format);
    if (value === undefined) return fallback;
    args[name] = value;
  }
  if (key === "drift.periodicError.learned") {
    const teeth = param("wormTeeth", p.wormTeeth, AUTO);
    args.teeth = teeth === undefined ? "" : ` ${t("guiding.finding.drift.periodicError.teeth", { wormTeeth: teeth })}`;
    args.predicting = p.predicting === true ? t("guiding.finding.drift.periodicError.predicting") : "";
  }
  const text = known(`guiding.finding.${key}`, args);
  return text === undefined ? fallback : { text, english: false };
}

/** Title, explanation and fix of an alert; unknown code names keep the daemon's English. */
export function alertTexts(alert: Schemas["GuiderAlertDto"]): {
  title: Text;
  explanation: Text | null;
  fix: Text | null;
} {
  const text = (key: string, original: string): Text => {
    const translated = alert.codeName ? known(key) : undefined;
    return translated === undefined ? { text: original, english: true } : { text: translated, english: false };
  };
  const part = (name: "explanation" | "fix"): Text | null => {
    const original = alert[name];
    return original ? text(`guiding.alertText.${alert.codeName}.${name}`, original) : null;
  };
  return {
    title: text(`guiding.alert.${alert.codeName}`, alert.title),
    explanation: part("explanation"),
    fix: part("fix"),
  };
}
