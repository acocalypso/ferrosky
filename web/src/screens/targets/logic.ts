// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// Coordinate input, sky position, chart data and site time of the targets screen.

import type { Schemas } from "$core/api";

export type Night = Schemas["NightForecast"];
export type Sample = Schemas["AltitudeSample"];
export type HorizonPoint = Schemas["HorizonPoint"];

export interface Position {
  raDeg: number;
  decDeg: number;
}

export interface Site {
  latitudeDeg: number;
  longitudeDeg: number;
  horizon: readonly HorizonPoint[];
}

export type RaUnit = "hours" | "degrees";

/**
 * Sign and up to three fields of a sexagesimal or decimal angle. Comma and point are both
 * decimal marks; `h m s`, degree and minute signs and colons separate fields.
 */
function fields(text: string): { negative: boolean; value: number; unit: RaUnit | null } | null {
  let rest = text.trim().replaceAll("−", "-").replaceAll(",", ".");
  const negative = rest.startsWith("-");
  if (negative || rest.startsWith("+")) rest = rest.slice(1).trim();
  const unit: RaUnit | null = /h/i.test(rest) ? "hours" : /[°º]|d/i.test(rest) ? "degrees" : null;
  const parts = rest.replace(/[hdms:°º'"′″’”]/gi, " ").trim().split(/\s+/);
  if (parts.length > 3 || !parts.every((p) => /^(\d+(\.\d*)?|\.\d+)$/.test(p))) return null;
  const numbers = parts.map(Number);
  const [whole = 0, minutes = 0, seconds = 0] = numbers;
  // Only the last field may have a fraction.
  if (minutes >= 60 || seconds >= 60 || numbers.slice(0, -1).some((n) => !Number.isInteger(n))) return null;
  return { negative, value: whole + minutes / 60 + seconds / 3600, unit };
}

/** Right ascension in degrees. `unit` applies when the text does not say `h` or `°`. */
export function parseRa(text: string, unit: RaUnit = "hours"): number | null {
  const angle = fields(text);
  if (!angle || angle.negative) return null;
  const degrees = (angle.unit ?? unit) === "hours" ? angle.value * 15 : angle.value;
  return degrees < 360 ? degrees : null;
}

/** Declination in degrees, -90 to 90. `-00 30` stays south. */
export function parseDec(text: string): number | null {
  const angle = fields(text);
  if (!angle || angle.unit === "hours" || angle.value > 90) return null;
  return angle.negative && angle.value !== 0 ? -angle.value : angle.value;
}

/** `05 35 17 -05 23 28` typed into the search field: RA, then a signed declination. */
export function parsePair(text: string): Position | null {
  const match = /^([^+\-−]+?)[\s;/]*([+\-−]\s*\d.*)$/.exec(text.trim().replace(/,(?=\s)/, " "));
  if (!match) return null;
  const [, ra = "", dec = ""] = match;
  // A catalogue name such as "Sh2-101" must not read as coordinates.
  if (!/^[\d\s.,:hms°d]+$/i.test(ra)) return null;
  if (!/[\s+]/.test(text.trim()) || !/\s|[h:]/.test(ra.trim())) return null;
  const raDeg = parseRa(ra);
  const decDeg = parseDec(dec);
  return raDeg === null || decDeg === null ? null : { raDeg, decDeg };
}

const RAD = Math.PI / 180;
const wrap = (deg: number) => ((deg % 360) + 360) % 360;
export const HALF_HOUR = 30 * 60_000;

/**
 * Altitude and azimuth (north through east) of a J2000 position, without precession and
 * refraction: within about half a degree, for the horizon check and the curve of positions the
 * daemon has no forecast for.
 */
export function altAz(position: Position, site: Site, ms: number): { altitudeDeg: number; azimuthDeg: number } {
  const days = ms / 86_400_000 + 2440587.5 - 2451545;
  const sidereal = 280.46061837 + 360.98564736629 * days + site.longitudeDeg;
  const h = (sidereal - position.raDeg) * RAD;
  const dec = position.decDeg * RAD;
  const lat = site.latitudeDeg * RAD;
  const sinAlt = Math.sin(lat) * Math.sin(dec) + Math.cos(lat) * Math.cos(dec) * Math.cos(h);
  const azimuth = Math.atan2(
    -Math.cos(dec) * Math.sin(h),
    Math.sin(dec) * Math.cos(lat) - Math.cos(dec) * Math.cos(h) * Math.sin(lat),
  );
  return { altitudeDeg: Math.asin(Math.max(-1, Math.min(1, sinAlt))) / RAD, azimuthDeg: wrap(azimuth / RAD) };
}

/** The custom horizon at an azimuth, linear between points and around north. */
export function horizonAt(points: readonly HorizonPoint[], azimuthDeg: number): number {
  const sorted = points
    .map((p) => ({ az: p.azimuthDeg ?? 0, alt: p.altitudeDeg ?? 0 }))
    .sort((a, b) => a.az - b.az);
  const first = sorted[0];
  const last = sorted.at(-1);
  if (!first || !last) return 0;
  if (sorted.length === 1) return first.alt;
  const az = wrap(azimuthDeg);
  const next = sorted.findIndex((p) => p.az > az);
  const before = next > 0 ? (sorted[next - 1] ?? last) : last;
  const after = next >= 0 ? (sorted[next] ?? first) : first;
  // Past the last point or before the first one the line runs through north.
  const span = after.az - before.az + (next > 0 ? 0 : 360);
  return span === 0 ? before.alt : before.alt + (wrap(az - before.az) / span) * (after.alt - before.alt);
}

export interface Level {
  altitudeDeg: number;
  horizonDeg: number;
}

/**
 * Altitude and horizon at `ms`, or `null` outside the curve. A forecast asked for "now" starts
 * a moment after the screen's clock, so a time shortly before it reads as its start.
 */
export function levelAt(curve: readonly Sample[], ms: number): Level | null {
  const first = curve[0];
  const start = first ? Date.parse(first.at) : NaN;
  if (first && ms < start && ms >= start - HALF_HOUR) {
    return { altitudeDeg: first.altitudeDeg, horizonDeg: first.horizonDeg };
  }
  for (let i = 1; i < curve.length; i++) {
    const a = curve[i - 1] as Sample;
    const b = curve[i] as Sample;
    const from = Date.parse(a.at);
    const to = Date.parse(b.at);
    if (ms < from || ms > to) continue;
    const f = to === from ? 0 : (ms - from) / (to - from);
    return {
      altitudeDeg: a.altitudeDeg + f * (b.altitudeDeg - a.altitudeDeg),
      horizonDeg: a.horizonDeg + f * (b.horizonDeg - a.horizonDeg),
    };
  }
  return null;
}

export type Visibility = "below" | "hidden" | "up";

/** Below the mathematical horizon, behind the custom horizon, or visible. */
export function visibility(level: Level): Visibility {
  if (level.altitudeDeg <= 0) return "below";
  return level.altitudeDeg <= level.horizonDeg ? "hidden" : "up";
}

export interface Span {
  start: number;
  end: number;
}

const span = (start: string, end: string): Span => ({ start: Date.parse(start), end: Date.parse(end) });

/** From an hour before sunset to an hour after sunrise; the whole day without both. */
export function chartSpan(night: Night): Span {
  const whole = span(night.windowStart, night.windowEnd);
  const set = night.sunHorizon.falling[0];
  const rise = night.sunHorizon.rising.find((r) => !set || Date.parse(r) > Date.parse(set));
  return {
    start: set ? Math.max(whole.start, Date.parse(set) - 3_600_000) : whole.start,
    end: rise ? Math.min(whole.end, Date.parse(rise) + 3_600_000) : whole.end,
  };
}

/** Whether the forecast window is over at `ms`, so the next one is the one to show. */
export function nightOver(night: Night, ms: number): boolean {
  const last = night.sunHorizon.rising.at(-1);
  return night.sunHorizon.falling.length > 0 && !!last && Date.parse(last) < ms;
}

const belowSpans = (window: Span, crossings: Night["civil"]): Span[] => {
  const events = [
    ...crossings.falling.map((t) => ({ t: Date.parse(t), down: true })),
    ...crossings.rising.map((t) => ({ t: Date.parse(t), down: false })),
  ].sort((a, b) => a.t - b.t);
  const out: Span[] = [];
  let from: number | null = events[0] && !events[0].down ? window.start : null;
  for (const event of events) {
    if (event.down) from ??= event.t;
    else if (from !== null) {
      out.push({ start: from, end: event.t });
      from = null;
    }
  }
  if (from !== null) out.push({ start: from, end: window.end });
  return out;
};

/** Shading of the chart: sunset to sunrise, and each deeper twilight on top of it. */
export function shades(night: Night): Span[] {
  const window = span(night.windowStart, night.windowEnd);
  return [
    ...belowSpans(window, night.sunHorizon),
    ...belowSpans(window, night.civil),
    ...belowSpans(window, night.nautical),
    ...night.darkWindows.map((w) => span(w.start, w.end)),
  ];
}

/** The time with the most altitude above the horizon, in the dark when there is darkness. */
export function bestTime(curve: readonly Sample[], night: Night): number | null {
  const dark = night.darkWindows.map((w) => span(w.start, w.end));
  const window = dark.length > 0 ? dark : [chartSpan(night)];
  let best: { ms: number; height: number } | null = null;
  for (const { start, end } of window) {
    for (let ms = start; ms <= end; ms += 5 * 60_000) {
      const level = levelAt(curve, ms);
      if (!level || visibility(level) !== "up") continue;
      const height = level.altitudeDeg - level.horizonDeg;
      if (!best || height > best.height) best = { ms, height };
    }
  }
  return best?.ms ?? null;
}

/** Hour and minute in an IANA zone; an unknown zone means the browser's. */
export function clock(ms: number, zone: string | null, locale: string): string {
  const options: Intl.DateTimeFormatOptions = { hour: "2-digit", minute: "2-digit", hourCycle: "h23" };
  try {
    return new Intl.DateTimeFormat(locale, { ...options, ...(zone ? { timeZone: zone } : {}) }).format(ms);
  } catch {
    return new Intl.DateTimeFormat(locale, options).format(ms);
  }
}

/** Full hours of the zone inside the span, every `step` hours of its clock. */
export function hourTicks({ start, end }: Span, zone: string | null, step: number): number[] {
  const quarter = 15 * 60_000;
  const ticks: number[] = [];
  for (let ms = Math.ceil(start / quarter) * quarter; ms <= end; ms += quarter) {
    const [hour = "", minute = ""] = clock(ms, zone, "en-GB").split(":");
    if (minute === "00" && Number(hour) % step === 0) ticks.push(ms);
  }
  return ticks;
}

/** Whether two zones show different clocks at `ms`. */
export function zonesDiffer(a: string | null, b: string | null, ms: number): boolean {
  const day = (zone: string | null) => {
    try {
      return new Intl.DateTimeFormat("en-GB", {
        day: "2-digit",
        hour: "2-digit",
        minute: "2-digit",
        ...(zone ? { timeZone: zone } : {}),
      }).format(ms);
    } catch {
      return "";
    }
  };
  return a !== null && day(a) !== day(b);
}

/** Angle between two positions in degrees. */
export function separationDeg(a: Position, b: Position): number {
  const h = (x: number) => Math.sin((x * RAD) / 2) ** 2;
  const x = h(a.decDeg - b.decDeg) + Math.cos(a.decDeg * RAD) * Math.cos(b.decDeg * RAD) * h(a.raDeg - b.raDeg);
  return (2 * Math.asin(Math.sqrt(Math.min(1, Math.max(0, x))))) / RAD;
}

export interface SearchQuery {
  text: string;
  type: string;
  maxMagnitude: number | null;
  constellation: string;
  /** In mag per square arcsecond; objects without a value drop out. */
  maxSurfaceBrightness: number | null;
  /** Only what stands high enough in the coming night. */
  tonight: boolean;
}

/** Whether there is anything to ask the catalogue. */
export const asks = (q: SearchQuery): boolean =>
  q.text.trim() !== "" || q.type !== "" || q.maxMagnitude !== null || q.maxSurfaceBrightness !== null || q.constellation.trim() !== "" || q.tonight;

/** A picture the daemon can take a framing from, by its name. */
export const isPicture = (name: string): boolean => /\.(fits?|fts|fz|xisf)$/i.test(name);

/**
 * Whether a picture was clearly taken with another camera or telescope: a side differs by more
 * than a tenth. The same rule as `FileFraming::differs_from` of the desktop app.
 */
export const fieldDiffers = (
  file: { widthDeg: number; heightDeg: number },
  own: { widthDeg: number; heightDeg: number },
): boolean =>
  Math.abs(file.widthDeg - own.widthDeg) > 0.1 * own.widthDeg ||
  Math.abs(file.heightDeg - own.heightDeg) > 0.1 * own.heightDeg;

/**
 * Runs the newest request only: waits `delay` ms, aborts the older one, and never delivers an
 * answer of an older one.
 */
export function debounced<A, R>(
  run: (arg: A, signal: AbortSignal) => Promise<R>,
  done: (result: { value: R } | { error: unknown }) => void,
  delay = 300,
): { request: (arg: A, now?: boolean) => void; cancel: () => void } {
  let timer: ReturnType<typeof setTimeout> | undefined;
  let current: AbortController | null = null;
  function cancel(): void {
    clearTimeout(timer);
    current?.abort();
    current = null;
  }
  return {
    cancel,
    request(arg, now = false) {
      cancel();
      const mine = new AbortController();
      current = mine;
      timer = setTimeout(
        () => {
          run(arg, mine.signal).then(
            (value) => current === mine && done({ value }),
            (error: unknown) => current === mine && done({ error }),
          );
        },
        now ? 0 : delay,
      );
    },
  };
}

/** Why the mount must not be sent to a target, in the order the user should fix it. */
export interface SlewState {
  online: boolean;
  control: boolean;
  connected: boolean;
  parked: boolean;
  sequence: boolean;
  busy: boolean;
  level: Level | null;
}

export function slewRefusal(s: SlewState): string | null {
  if (!s.online) return "offline";
  if (!s.control) return "scope";
  if (!s.connected) return "mount";
  if (s.parked) return "parked";
  if (s.sequence) return "sequence";
  if (s.busy) return "busy";
  if (!s.level) return "unknown";
  const seen = visibility(s.level);
  return seen === "up" ? null : seen;
}

/** The catalogue object types of the bundled packs; the API matches them exactly. */
export const TYPES = [
  "Galaxy",
  "Galaxy pair",
  "Galaxy triplet",
  "Galaxy group",
  "Nebula",
  "Emission nebula",
  "Reflection nebula",
  "Dark nebula",
  "H II region",
  "Planetary nebula",
  "Supernova remnant",
  "Open cluster",
  "Globular cluster",
  "Cluster with nebulosity",
  "Stellar association",
  "Double star",
  "Deep-sky object",
] as const;
