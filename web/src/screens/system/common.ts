// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { problemText, t } from "$core/i18n.svelte";
import { session } from "$core/session.svelte";
import type { Scope } from "$core/api";
import { toast } from "$ui";

/** Why an action of this scope is not possible now, or `undefined`. */
export function blocked(scope: Scope): string | undefined {
  if (session.phase !== "online") return t("system.offline");
  return session.can(scope) ? undefined : t(`system.need.${scope}`);
}

export function fail(error: unknown): void {
  toast({ tone: "danger", text: problemText(error) });
}

export function done(text: string): void {
  toast({ tone: "success", text });
}

/** The text of `key`, or `fallback` when there is none (step names). */
export function known(key: string, fallback: string): string {
  const text = t(key);
  return text === key ? fallback : text;
}

export { jobName } from "../../shell/alerts";
export const deviceName = (kind: string) => known(`core.device.${kind}`, kind);
