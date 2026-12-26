// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// Pure logic of the motorized polar adjuster, the same as in the desktop interface.

import { ApiProblem, api, unwrap, type Schemas } from "$core/api";
import { formatNumber } from "$core/format";
import { problemText, t } from "$core/i18n.svelte";

export type Adjuster = Schemas["PolarAdjusterDto"];
export type Kind = Schemas["PolarAdjusterKind"];
export type Option = Schemas["PolarAdjusterOption"];
export type Settings = Schemas["PolarAdjusterSettings"];
export type Axis = Schemas["PolarAdjusterAxis"];
export type Step = Schemas["PolarAdjusterStepEvent"];

export const AXES: readonly Axis[] = ["azimuth", "altitude"];

/** The name of a kind. Adjusters have product names; another program is no product. */
export const nameOf = (option: Option | undefined): string =>
  option?.kind === "external" ? t("polar.adjuster.external") : (option?.name ?? "");

/** The adjuster of the active profile; `null` for a daemon that does not know adjusters. */
export async function loadAdjuster(signal?: AbortSignal): Promise<Adjuster | null> {
  try {
    return await unwrap(api.GET("/polar-alignment/adjuster", { ...(signal ? { signal } : {}) }));
  } catch (error) {
    if (error instanceof ApiProblem && error.status === 404) return null;
    throw error;
  }
}

/** Lengths of a hand move in arcminutes that the adjuster accepts. */
export function moveSteps(max: number): number[] {
  return [1, 5, 15, 60].filter((step) => step <= max);
}

/** The chosen length while it is allowed, else 5 arcminutes or the largest move. */
export function moveStep(chosen: number | null, max: number): number {
  return chosen !== null && chosen <= max ? chosen : Math.min(max, 5);
}

export const isSerial = (address: string): boolean => address.startsWith("/") || /^com/i.test(address);

/** The form that chooses an adjuster. */
export interface Choice {
  kind: Kind;
  network: boolean;
  port: string;
  host: string;
}

export const optionOf = (dto: Adjuster, kind: Kind): Option | undefined => dto.available.find((o) => o.kind === kind);

export function choiceOf(dto: Adjuster): Choice {
  const kind = dto.kind === "none" ? (dto.available[0]?.kind ?? dto.kind) : dto.kind;
  const option = optionOf(dto, kind);
  const network = Boolean(option?.network && (!option.serial || (dto.address !== "" && !isSerial(dto.address))));
  return { kind, network, port: network ? "" : dto.address, host: network ? dto.address : "" };
}

/** The address to save, or `null` while one is missing. */
export function addressOf(choice: Choice, option: Option | undefined): string | null {
  if (!option || !(option.serial || option.network)) return "";
  const network = usesNetwork(choice, option);
  const typed = (network ? choice.host : choice.port).trim();
  return (network && option.defaultAddress) || typed !== "" ? typed : null;
}

/** USB or network: the user's pick only counts when the adjuster has both. */
export const usesNetwork = (choice: Choice, option: Option): boolean =>
  option.serial && option.network ? choice.network : option.network;

export function isMoving(dto: Adjuster): boolean {
  return Boolean(dto.status?.moving) || (dto.operation != null && dto.operation !== "connect");
}

/** The state of the program that moves the axes, with its own words. */
function programText(dto: Adjuster): string {
  const program = dto.controller;
  if (!program) return t("polar.adjuster.external.waiting");
  const key = dto.operation === "align" ? "aligning" : program.ready ? "ready" : "notReady";
  const state = t(`polar.adjuster.external.${key}`, { name: program.name });
  return program.detail ? `${state} (${program.detail})` : state;
}

/** What the adjuster does, in words. */
export function stateText(dto: Adjuster): string {
  if (dto.kind === "external") return programText(dto);
  const operations = {
    connect: "connecting",
    move: "moving",
    home: "homing",
    calibrate: "calibrating",
    align: "aligning",
  } as const;
  const key = dto.operation
    ? operations[dto.operation]
    : !dto.connected
      ? "offline"
      : isMoving(dto)
        ? "moving"
        : "idle";
  return t(`polar.adjuster.${key}`);
}

/** Whether the motors turn the axes of this alignment. */
export function motorsAligning(dto: Adjuster | null | undefined, step: Step | null | undefined): boolean {
  return Boolean(step?.automatic && dto?.connected && dto.automatic);
}

/** The text of a reason the daemon gave, or its English explanation. */
export function reasonText(
  reason: string | null | undefined,
  args: Record<string, string> | undefined,
  detail: string | null | undefined,
): string {
  return problemText(new ApiProblem(0, { reason: reason ?? undefined, args, detail: detail ?? undefined }));
}

export function signed(value: number, digits: number): string {
  return `${value >= 0 ? "+" : ""}${formatNumber(value, digits)}`;
}

const WHY: Record<string, string> = {
  "within-tolerance": "tolerance",
  "no-useful-move": "noMove",
  unstable: "unstable",
  "near-east-west": "eastWest",
};

/** One sentence about the latest step of the motors. */
export function stepText(step: Step): string {
  const why = () => {
    const known = step.reason ? WHY[step.reason] : undefined;
    return known ? t(`polar.adjuster.why.${known}`) : reasonText(step.reason, step.reasonArgs, step.detail);
  };
  switch (step.outcome) {
    case "moved":
      return step.azimuthArcmin != null && step.altitudeArcmin != null
        ? t(step.probe ? "polar.adjuster.step.probe" : "polar.adjuster.step.moved", {
            azimuth: signed(step.azimuthArcmin, 1),
            altitude: signed(step.altitudeArcmin, 1),
          })
        : t("polar.adjuster.step.movedSome");
    case "held":
    case "skipped":
    case "failed":
      return t(`polar.adjuster.step.${step.outcome}`, { why: why() });
    default:
      return t(`polar.adjuster.step.${step.outcome}`);
  }
}

/** Equal values, whatever the order of the keys. */
export function same(a: unknown, b: unknown): boolean {
  if (a === b) return true;
  if (typeof a !== "object" || typeof b !== "object" || a === null || b === null) return false;
  const keys = new Set([...Object.keys(a), ...Object.keys(b)]);
  return [...keys].every((k) => same((a as Record<string, unknown>)[k], (b as Record<string, unknown>)[k]));
}

/** A raised OAPA move cap above the limit of the daemon needs a confirmation. */
export function needsCapConfirm(dto: Adjuster, edited: Settings): boolean {
  const cap = edited.oapa?.moveCapArcmin;
  const before = dto.settings?.oapa?.moveCapArcmin ?? 0;
  return dto.kind === "oapa" && cap !== undefined && cap > dto.moveCapConfirmAboveArcmin && cap > before;
}
