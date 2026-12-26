// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// Theme settings of this browser. `public/theme.js` applies the same keys before first paint.

export type Theme = "day" | "dark" | "night";

const THEME_KEY = "ferrosky.theme";
const BRIGHTNESS_KEY = "ferrosky.nightBrightness";
const PREVIOUS_KEY = "ferrosky.themeBeforeNight";
/** The ground colour of each theme, for the browser's own chrome. */
const GROUND: Record<Theme, string> = { day: "#eef2f4", dark: "#0b1119", night: "#000000" };

function read(key: string): string | null {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}

function write(key: string, value: string): void {
  try {
    localStorage.setItem(key, value);
  } catch {
    // Not remembered.
  }
}

const isTheme = (value: string | null): value is Theme =>
  value === "day" || value === "dark" || value === "night";

const saved = read(THEME_KEY);
const level = Number(read(BRIGHTNESS_KEY));
let current = $state<Theme>(isTheme(saved) ? saved : "dark");
let brightness = $state(level >= 0.3 && level <= 1 ? level : 1);

function apply(): void {
  const root = document.documentElement;
  root.dataset.theme = current;
  root.style.setProperty("--night-brightness", String(brightness));
  const meta = (name: string, content: string) =>
    document.querySelector(`meta[name="${name}"]`)?.setAttribute("content", content);
  meta("theme-color", GROUND[current]);
  meta("color-scheme", current === "day" ? "light" : "dark");
}

function set(next: Theme): void {
  if (next === "night" && current !== "night") write(PREVIOUS_KEY, current);
  current = next;
  write(THEME_KEY, next);
  apply();
}

export const theme = {
  get current(): Theme {
    return current;
  },
  get brightness(): number {
    return brightness;
  },
  set,
  setBrightness(value: number): void {
    brightness = Math.min(1, Math.max(0.3, value));
    write(BRIGHTNESS_KEY, String(brightness));
    apply();
  },
  /** Night on, or back to the theme used before. */
  toggleNight(): void {
    const previous = read(PREVIOUS_KEY);
    set(current !== "night" ? "night" : previous === "day" ? "day" : "dark");
  },
};

apply();
