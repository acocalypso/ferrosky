// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// Moving the mount to a target and saving a target, for the targets screen and the atlas.

import { api, unwrap } from "$core/api";
import { problemText, t } from "$core/i18n.svelte";
import type { Job } from "$core/jobs.svelte";
import { confirm, toast } from "$ui";
import type { Position } from "./logic";
import { motion, type MotionKind } from "./motion.svelte";

export interface CenterOptions {
  exposureS: number;
  toleranceArcsec: number;
  sync: boolean;
}

export const CENTER_DEFAULTS: CenterOptions = { exposureS: 2, toleranceArcsec: 30, sync: true };

/**
 * Ask, check again and send the mount to a J2000 position. `refusal` gives the reason key that
 * speaks against it at the time of the call: the sky and the mount move on while the question
 * is open. `warning` stands before the usual one.
 */
export async function moveMount(
  kind: MotionKind,
  goal: Position & { name: string },
  refusal: () => string | null,
  options: CenterOptions = CENTER_DEFAULTS,
  warning = "",
): Promise<void> {
  const ok = await confirm({
    title: t(`targets.confirm.${kind}`, { name: goal.name }),
    message: [warning, t("targets.confirm.moves")].filter(Boolean).join(" "),
    confirmLabel: t(`targets.action.${kind}`),
    cancelLabel: t("targets.cancel"),
    closeLabel: t("targets.close"),
  });
  if (!ok) return;
  const again = refusal();
  if (again) {
    toast({ tone: "danger", text: t(`targets.why.${again}`) });
    return;
  }
  const target = { raDeg: goal.raDeg, decDeg: goal.decDeg, epoch: "j2000" as const };
  motion.start(
    kind,
    goal.name,
    async () =>
      (await unwrap(
        kind === "slew"
          ? api.POST("/devices/mount/slew", { body: { target, guard: true } })
          : api.POST("/observatory/center", {
              body: {
                target,
                capture: { exposureS: options.exposureS },
                toleranceArcsec: options.toleranceArcsec,
                sync: options.sync,
                guard: true,
              },
            }),
      )) as Job,
  );
}

/** The atlas at a position, with the object and the camera angle when they are known. */
export function atlasPath(goal: Position & { name: string; catalogId?: string | null | undefined; rotationDeg?: number | null | undefined }): string {
  const query = new URLSearchParams({ ra: String(goal.raDeg), dec: String(goal.decDeg), name: goal.name });
  if (goal.catalogId) query.set("obj", goal.catalogId);
  if (goal.rotationDeg) query.set("rot", String(((goal.rotationDeg % 360) + 360) % 360));
  return `/atlas?${query}`;
}

/** Save a target in the profile; the result is shown as a message. */
export async function saveTarget(goal: Position & { name: string; catalogId?: string | undefined; rotationDeg?: number | null }): Promise<void> {
  try {
    await unwrap(
      api.POST("/targets", {
        body: {
          name: goal.name.slice(0, 100),
          raDeg: goal.raDeg,
          decDeg: goal.decDeg,
          ...(goal.catalogId ? { catalogObjectId: goal.catalogId } : {}),
          ...(goal.rotationDeg ? { rotationDeg: goal.rotationDeg % 360 } : {}),
        },
      }),
    );
    toast({ tone: "success", text: t("targets.saved.done") });
  } catch (error) {
    toast({ tone: "danger", text: problemText(error) });
  }
}
