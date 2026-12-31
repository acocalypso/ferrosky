// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// The form of a notification channel: its fields per kind and what is sent.

import type { Schemas } from "$core/api";

export interface ChannelField {
  name: string;
  /** End of the text key of the label, when it is not the name. */
  label?: string;
  /** Write-only. */
  secret?: boolean;
  required?: boolean;
  /** Values to choose from; the first one is the default. */
  choice?: readonly string[];
  number?: boolean;
  /** Several values, separated by commas. */
  list?: boolean;
  /** The label itself says what an empty field means. */
  explained?: boolean;
  /** End of the text key of a line below the field. */
  help?: string;
}

export const FIELDS: Record<string, readonly ChannelField[]> = {
  ntfy: [{ name: "server" }, { name: "topic", required: true }, { name: "token", secret: true }],
  pushover: [
    { name: "appToken", secret: true, required: true },
    { name: "userKey", secret: true, required: true },
    { name: "device" },
  ],
  discord: [{ name: "webhookUrl", secret: true, required: true }],
  webhook: [{ name: "url", secret: true, required: true }, { name: "token", secret: true }],
  email: [
    { name: "server", label: "mailServer", required: true },
    { name: "security", choice: ["tls", "startTls", "none"], required: true },
    { name: "port", number: true },
    { name: "username" },
    { name: "password", secret: true, help: "passwordHint" },
    { name: "from", explained: true },
    { name: "to", list: true, required: true, help: "toHelp" },
  ],
};

export type Values = Readonly<Record<string, string>>;

const MOST_RECIPIENTS = 10;
const valueOf = (field: ChannelField, values: Values) => values[field.name]?.trim() || field.choice?.[0] || "";
const listOf = (text: string) => text.split(/[,;\n]/).map((part) => part.trim()).filter(Boolean);

/** True while a required field is empty. */
export const lacks = (kind: string, values: Values): boolean =>
  FIELDS[kind]!.some((field) => field.required && !valueOf(field, values)) ||
  (kind === "email" && !values.username?.trim() && !values.from?.trim());

/** Values that cannot be right: the end of a text key by field name. Empty fields are not listed. */
export function mistakes(kind: string, values: Values): Record<string, string> {
  const found: Record<string, string> = {};
  if (kind !== "email") return found;
  const [port = "", username = "", from = "", to = ""] = ["port", "username", "from", "to"].map((name) => values[name]?.trim());
  if (port && !(/^\d{1,5}$/.test(port) && Number(port) >= 1 && Number(port) <= 65_535)) found.port = "portInvalid";
  if (from) {
    if (!from.includes("@")) found.from = "addressInvalid";
  } else if (username && !username.includes("@")) found.from = "fromNeeded";
  const recipients = listOf(to);
  if (recipients.length > MOST_RECIPIENTS) found.to = "tooMany";
  else if (recipients.some((address) => !address.includes("@"))) found.to = "addressInvalid";
  return found;
}

/** The settings as the daemon takes them, without the empty fields. */
export function settingsOf(kind: string, values: Values): Schemas["ChannelSettingsInput"] {
  const settings: Record<string, unknown> = { kind };
  for (const field of FIELDS[kind]!) {
    const text = valueOf(field, values);
    if (text) settings[field.name] = field.list ? listOf(text) : field.number ? Number(text) : text;
  }
  return settings as unknown as Schemas["ChannelSettingsInput"];
}

/** Field of a refused value: `/settings/to/1` belongs to `to`. */
export function fieldOf(kind: string, pointer: string): string | undefined {
  const parts = pointer.split("/");
  return ["name", ...FIELDS[kind]!.map((field) => field.name)].find((name) => parts.includes(name));
}
