// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// Daemon events that deserve attention, shown as toasts. Repeats update one toast.

import { problemText, t } from "$core/i18n.svelte";
import { subscribe, type ServerEvent } from "$core/events";
import { ApiProblem } from "$core/api";
import { dismissToast, toast } from "$ui";
import { toasts } from "$ui/toast.svelte";
import type { Tone } from "$ui";

/** A repeat within this time of the last one is counted, not shown again after a dismissal. */
const QUIET_MS = 30_000;
const MAX_SHOWN = 4;

interface Alert {
  key: string;
  text: string;
  tone: Tone;
}

interface Group {
  count: number;
  last: number;
  id: number;
}

const groups = new Map<string, Group>();

export function raise({ key, text, tone }: Alert, now = Date.now()): void {
  const group = groups.get(key);
  const recent = group !== undefined && now - group.last < QUIET_MS;
  const item = group && toasts.items.find((entry) => entry.id === group.id);
  if (group && item) {
    group.count += 1;
    group.last = now;
    item.text = `${text} (×${group.count})`;
    return;
  }
  if (group && recent) {
    group.count += 1;
    group.last = now;
    return;
  }
  const shown = [...groups.values()].filter((g) => toasts.items.some((e) => e.id === g.id));
  if (shown.length >= MAX_SHOWN) dismissToast(shown.sort((a, b) => a.last - b.last)[0]?.id ?? 0);
  toast({ text, tone });
  groups.set(key, { count: 1, last: now, id: toasts.items.at(-1)?.id ?? 0 });
}

/** Forget all groups (sign out, tests). */
export function resetAlerts(): void {
  for (const group of groups.values()) dismissToast(group.id);
  groups.clear();
}

const text = (value: unknown): string => (typeof value === "string" ? value : "");

function device(kind: unknown): string {
  return t(`core.device.${text(kind).replace(/[A-Z]/g, (c) => `-${c.toLowerCase()}`)}`);
}

function problem(value: unknown): string {
  return problemText(ApiProblem.from((value as { status?: number } | null)?.status ?? 0, value));
}

/** The alert for an event, or `null` when it needs none. */
export function alertFor(event: ServerEvent): Alert | null {
  const data = event.data as Record<string, unknown>;
  switch (event.topic) {
    case "guider.alert": {
      const severity = text(data.severity).toLowerCase();
      if (severity === "info") return null;
      const title = text(data.title);
      return {
        key: `guider.${text(data.code) || data.code}.${title}`,
        text: t("shell.alert.guider", { text: [title, text(data.fix)].filter(Boolean).join(". ") }),
        tone: severity === "critical" ? "danger" : "warning",
      };
    }
    case "guider.starLost":
      return { key: "starLost", text: t("shell.alert.starLost"), tone: "warning" };
    case "job.finished": {
      if (data.state !== "failed") return null;
      const kind = text(data.kind);
      // The stop control reports its own jobs.
      if (kind === "observatory.stop") return null;
      return {
        key: `job.${kind}`,
        text: t("shell.alert.jobFailed", { job: jobName(kind), reason: problem(data.error) }),
        tone: "danger",
      };
    }
    case "device.faulted":
      return {
        key: `fault.${text(data.kind)}`,
        text: t("shell.alert.fault", { device: device(data.kind), reason: problem(data.problem) }),
        tone: "danger",
      };
    case "device.disconnected":
      if (data.reason !== "lost") return null;
      return {
        key: `lost.${text(data.kind)}`,
        text: t("shell.alert.lost", { device: device(data.kind) }),
        tone: "danger",
      };
    case "image.saveFailed":
      return {
        key: "saveFailed",
        text: t("shell.alert.saveFailed", { reason: problem(data.problem) }),
        tone: "danger",
      };
    default:
      return null;
  }
}

/** The name of a job kind, or the kind itself. */
export function jobName(kind: string): string {
  const key = `shell.job.${kind}`;
  const name = t(key);
  return name === key ? kind : name;
}

export const ALERT_TOPICS = [
  "guider.alert",
  "guider.starLost",
  "job.finished",
  "device.faulted",
  "device.disconnected",
  "image.saveFailed",
] as const;

export function watchAlerts(): () => void {
  const stop = subscribe(ALERT_TOPICS, (event) => {
    const alert = alertFor(event);
    if (alert) raise(alert);
  });
  return () => {
    stop();
    resetAlerts();
  };
}
