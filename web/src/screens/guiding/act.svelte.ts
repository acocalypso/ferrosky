// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// Pending state of actions, shared by the guiding, polar alignment and focus screens.

import { ApiProblem } from "$core/api";
import { problemText, t } from "$core/i18n.svelte";
import { runJob, type Job } from "$core/jobs.svelte";
import { session } from "$core/session.svelte";
import { toast } from "$ui";

/** Why nothing can be changed right now, or `undefined`. */
export function blocked(): string | undefined {
  if (session.phase !== "online") return t("guiding.blocked.offline");
  if (!session.can("control")) return t("guiding.blocked.scope");
  return undefined;
}

export function actions() {
  const busy = $state<Record<string, boolean>>({});

  async function run(key: string, request: () => Promise<unknown>): Promise<boolean> {
    if (busy[key]) return false;
    busy[key] = true;
    try {
      await request();
      return true;
    } catch (error) {
      // A cancelled job is the answer to a stop, not a failure.
      if (!(error instanceof ApiProblem && error.reason === "operation-cancelled")) {
        toast({ tone: "danger", text: problemText(error) });
      }
      return false;
    } finally {
      busy[key] = false;
    }
  }

  return {
    run,
    /** A request answered by a job: busy until the job has ended. */
    job: (key: string, start: () => Promise<Job>): Promise<boolean> => run(key, () => runJob(start).done),
    busy: (key: string): boolean => busy[key] === true,
  };
}
