// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { ApiProblem, type RefusedValue } from "./api";

export type Locale = "en" | "de";
type Table = Record<string, string>;

const KEY = "ferrosky.locale";
const english = Object.assign(
  {},
  ...Object.values(
    import.meta.glob<Table>("../../locales/en/*.json", { eager: true, import: "default" }),
  ),
) as Table;
const german = import.meta.glob<Table>("../../locales/de/*.json", { import: "default" });

let current = $state<Locale>("en");
let table = $state.raw<Table>(english);
let wanted: Locale = "en";

/** The active language. */
export const locale = {
  get current(): Locale {
    return current;
  },
};

/** Switch the language and remember it. */
export async function setLocale(next: Locale): Promise<void> {
  wanted = next;
  try {
    localStorage.setItem(KEY, next);
  } catch {
    // Not remembered.
  }
  const loaded =
    next === "de"
      ? (Object.assign({}, ...(await Promise.all(Object.values(german).map((f) => f())))) as Table)
      : english;
  if (wanted !== next) return;
  table = loaded;
  current = next;
  if (globalThis.document) document.documentElement.lang = next;
}

/** Storage, then the browser language, then English. */
export function detectLocale(): Locale {
  let saved: string | null = null;
  try {
    saved = localStorage.getItem(KEY);
  } catch {
    // Ignored.
  }
  for (const tag of [saved, ...(globalThis.navigator?.languages ?? [])]) {
    const language = tag?.slice(0, 2).toLowerCase();
    if (language === "de" || language === "en") return language;
  }
  return "en";
}

function lookup(key: string): string | undefined {
  return table[key] ?? english[key];
}

/**
 * Text for `key` with `{name}` placeholders. With a numeric `count` the key `key.one` or
 * `key.other` is used.
 */
export function t(key: string, args: Record<string, string | number> = {}): string {
  let text = lookup(key);
  if (typeof args.count === "number") {
    const category = new Intl.PluralRules(current).select(args.count);
    text = lookup(`${key}.${category}`) ?? lookup(`${key}.other`) ?? text;
  }
  if (text === undefined) {
    if (import.meta.env.DEV) console.warn(`missing text: ${key}`);
    return key;
  }
  return text.replace(/\{(\w+)\}/g, (all, name: string) => {
    const value = args[name];
    if (value === undefined) return all;
    return typeof value === "number" ? new Intl.NumberFormat(current).format(value) : value;
  });
}

/** Why one value was refused: the translated reason, else the daemon's English message. */
export function refusedText(value: RefusedValue): string {
  const key = `core.error.${value.reason}`;
  return value.reason && lookup(key) ? t(key, value.reasonArgs ?? {}) : value.message;
}

/** Reasons that say only that a value was refused; the text then names the field. */
const NAMES_FIELD = new Set(["request-body-invalid", "notification-channel-invalid"]);

/** A message for the user: the translated reason, else the daemon's English `detail`. */
export function problemText(error: unknown): string {
  if (!(error instanceof ApiProblem)) return t("core.error.unknown");
  // A refused value names its field, since one form has several.
  const refused = error.errors[0];
  const field = refused?.pointer.split("/").at(-1);
  if (refused && field && (!error.reason || NAMES_FIELD.has(error.reason) || error.reason.startsWith("value-"))) return `${field}: ${refusedText(refused)}`;
  const key = `core.error.${error.reason}`;
  const template = error.reason ? lookup(key) : undefined;
  if (template) {
    const args = { ...error.args };
    if (args.device) args.device = lookup(`core.device.${args.device}`) ?? args.device;
    const text = t(key, args);
    if (!/\{\w+\}/.test(text)) return text;
  }
  if (error.detail) return error.detail;
  if (error.status === 0) return t("core.error.unknown");
  return t("core.error.http", { status: String(error.status) });
}

/** The text of a reason the daemon gave, or its English explanation. */
export function reasonText(
  reason: string | null | undefined,
  args: Record<string, string> | undefined,
  detail: string | null | undefined,
): string {
  return problemText(new ApiProblem(0, { reason: reason ?? undefined, args, detail: detail ?? undefined }));
}

/** Resolves when the initial language is loaded. */
export const localeReady: Promise<void> = setLocale(detectLocale());
