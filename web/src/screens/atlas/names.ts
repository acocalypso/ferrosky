// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// What the atlas objects are called on the page.

import type { SelectedTarget } from "@acocalypso/celestia-atlas";
import { t } from "$core/i18n.svelte";
import { TYPES } from "../targets/logic";

const BODIES = ["sun", "moon", "mercury", "venus", "mars", "jupiter", "saturn", "uranus", "neptune", "pluto"];
const KINDS: Record<string, string> = {
  star: "star",
  planet: "planet",
  "dwarf planet": "dwarfPlanet",
  "natural satellite": "satellite",
  comet: "comet",
};

export const bodyKey = (id: string | undefined): string | null => {
  const key = id?.replace("solar-system:", "") ?? "";
  return id?.startsWith("solar-system:") && BODIES.includes(key) ? key : null;
};

export function typeName(type: string | undefined): string {
  if (!type) return "";
  const known = TYPES.find((each) => each.toLowerCase() === type.toLowerCase());
  if (known) return t(`targets.type.${known}`);
  const kind = KINDS[type.toLowerCase().replaceAll(/[-_]/g, " ")];
  return kind ? t(`atlas.type.${kind}`) : type;
}

/** One line for lists: number and title. */
export function lineOf(target: Pick<SelectedTarget, "id" | "name" | "displayName">): string {
  const { number, title } = titleOf(target);
  return [number, title].filter(Boolean).join(", ");
}

/** Title of an object, and its number when that is not the title. */
export function titleOf(target: Pick<SelectedTarget, "id" | "name" | "displayName">): { title: string; number: string } {
  const body = bodyKey(target.id);
  if (body) return { title: t(`atlas.body.${body}`), number: "" };
  const title = target.name || target.displayName || target.id || "";
  const number = target.id && !target.id.includes(":") && target.id !== title ? target.id : "";
  return { title, number };
}
