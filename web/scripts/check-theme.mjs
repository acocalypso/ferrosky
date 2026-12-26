// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Checks contrast in every theme, that night is red only, and that no colour bypasses tokens.
import { readdirSync, readFileSync } from "node:fs";
import { extname, join, relative } from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("../src/", import.meta.url));
const css = readFileSync(join(root, "styles/tokens.css"), "utf8").replace(/\/\*[\s\S]*?\*\//g, "");
const errors = [];

function theme(name) {
  const block = new RegExp(`\\[data-theme="${name}"\\]\\s*\\{([^}]*)\\}`).exec(css)?.[1];
  if (!block) throw new Error(`no block for theme ${name}`);
  const colors = new Map();
  for (const [, key, value] of block.matchAll(/(--color-[\w-]+)\s*:\s*([^;]+);/g)) {
    colors.set(key, value.trim());
  }
  return colors;
}

/** [r, g, b] at full night brightness, or null for a form this script does not know. */
function parse(value) {
  const hex = /^#([0-9a-f]{6})$/i.exec(value)?.[1];
  if (hex) return [0, 2, 4].map((i) => parseInt(hex.slice(i, i + 2), 16));
  const dimmed = /^rgb\(calc\((\d+) \* var\(--night-level\)\) 0 0\)$/.exec(value)?.[1];
  if (dimmed) return [Number(dimmed), 0, 0];
  const plain = /^rgb\((\d+) (\d+) (\d+)(?: \/ [\d.]+)?\)$/.exec(value);
  return plain ? plain.slice(1, 4).map(Number) : null;
}

const luminance = (rgb) => {
  const [r, g, b] = rgb.map((c) => {
    const s = c / 255;
    return s <= 0.04045 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
};
const contrast = (a, b) => {
  const [low, high] = [luminance(a), luminance(b)].sort((x, y) => x - y);
  return (high + 0.05) / (low + 0.05);
};

const backgrounds = ["ground", "surface", "raised"];
const textPairs = [
  ...["ink", "ink-muted", "accent", "danger", "warning", "attention", "success", "info"].flatMap(
    (ink) => backgrounds.map((bg) => [ink, bg]),
  ),
  ["ink", "viewport"],
  ["ink", "hover"],
  ["on-accent", "accent-fill"],
  ["on-danger", "danger-fill"],
  ["on-selection", "selection"],
];
const edgePairs = [
  ...["line", "focus"].flatMap((edge) => backgrounds.map((bg) => [edge, bg])),
  ...["chart-1", "chart-2", "chart-3", "marker"].flatMap((edge) =>
    ["viewport", "surface"].map((bg) => [edge, bg]),
  ),
];

const names = [...theme("dark").keys()];
let checked = 0;
for (const name of ["day", "dark", "night"]) {
  const colors = theme(name);
  for (const key of names) if (!colors.has(key)) errors.push(`${name}: ${key} is missing`);
  if (name === "night") {
    for (const [key, value] of colors) {
      const rgb = parse(value);
      if (!rgb) errors.push(`night: ${key} has an unreadable value "${value}"`);
      else if (rgb[1] !== 0 || rgb[2] !== 0) errors.push(`night: ${key} has green or blue`);
    }
  }
  for (const [pairs, minimum] of [
    [textPairs, 4.5],
    [edgePairs, 3],
  ]) {
    for (const [fore, back] of pairs) {
      const a = parse(colors.get(`--color-${fore}`) ?? "");
      const b = parse(colors.get(`--color-${back}`) ?? "");
      checked += 1;
      if (!a || !b) errors.push(`${name}: cannot read ${fore} or ${back}`);
      // The desktop's third night series is dimmer on purpose; dash patterns carry it.
      else if (contrast(a, b) < (name === "night" && fore === "chart-3" ? 2 : minimum)) {
        errors.push(
          `${name}: ${fore} on ${back} is ${contrast(a, b).toFixed(2)}:1, needs ${minimum}:1`,
        );
      }
    }
  }
}

// Components and shared styles must take every colour from the tokens.
const literal =
  /#[0-9a-f]{3,8}\b|\b(?:rgba?|hsla?|oklch)\(|(?:color|background|border|fill|stroke)\s*[:=]\s*"?(?:white|black|red|green|blue|gr[ae]y)\b/i;
function scan(directory) {
  for (const entry of readdirSync(directory, { withFileTypes: true })) {
    const path = join(directory, entry.name);
    if (entry.isDirectory()) scan(path);
    else if ([".svelte", ".css", ".ts"].includes(extname(path))) {
      if (entry.name === "tokens.css" || entry.name.endsWith(".test.ts")) continue;
      readFileSync(path, "utf8")
        .split("\n")
        .forEach((line, i) => {
          if (literal.test(line)) {
            errors.push(`${relative(root, path)}:${i + 1}: colour literal outside tokens.css`);
          }
        });
    }
  }
}
scan(join(root, "lib/ui"));
scan(join(root, "styles"));

if (errors.length > 0) {
  console.error(errors.join("\n"));
  process.exit(1);
}
console.log(`theme check passed: ${checked} contrast pairs, night is red only`);
