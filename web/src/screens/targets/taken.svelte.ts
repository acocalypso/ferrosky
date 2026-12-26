// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// The framing taken over from a picture. Kept outside the components, because the screen changes
// to the found position while a picture is being solved.

import { api, unwrap, upload, type Schemas } from "$core/api";
import { problemText, t } from "$core/i18n.svelte";
import { runJob, type Job, type JobRun } from "$core/jobs.svelte";
import { navigate } from "$core/router.svelte";
import { toast } from "$ui";

type FileFraming = Schemas["FileFraming"];

let run = $state.raw<JobRun | null>(null);
let sending = $state.raw<AbortController | null>(null);
let found = $state.raw<FileFraming | null>(null);

/** The angle for the camera, rounded for its number field. */
export const cameraAngle = (framing: FileFraming): number => (Math.round(framing.positionAngleDeg * 100) / 100) % 360;

/** Start the job and show the framing when it is done; `stem` names the target without a header name. */
function follow(start: () => Promise<Job>, stem: string): void {
  if (run?.running) return;
  const mine = runJob(start);
  run = mine;
  mine.done.then(
    (job) => {
      const framing = job.result as unknown as FileFraming;
      const { raDeg, decDeg } = framing.center;
      found = framing;
      navigate(
        `/targets?${new URLSearchParams({
          ra: String(raDeg),
          dec: String(decDeg),
          name: (framing.objectName || stem).slice(0, 100),
          rot: String(cameraAngle(framing)),
        })}`,
      );
    },
    // Shown from `run`.
    () => {},
  );
}

const stem = (path: string) => (path.split("/").pop() ?? path).replace(/\.[^.]+$/, "");

export const taken = {
  get run() {
    return run;
  },
  get sending() {
    return sending !== null;
  },
  get last() {
    return found;
  },
  /** The framing that belongs to a position, or `null` when another target is shown. */
  at(raDeg: number, decDeg: number): FileFraming | null {
    const c = found?.center;
    return c && Math.abs(c.raDeg - raDeg) < 1e-9 && Math.abs(c.decDeg - decDeg) < 1e-9 ? found : null;
  },
  /** A picture on the computer of the daemon. */
  fromRoot(root: string, path: string): void {
    follow(async () => (await unwrap(api.POST("/framing/file", { body: { root, path } }))) as Job, stem(path));
  },
  /** A picture on this device. */
  fromUpload(file: File): void {
    follow(async () => {
      const mine = (sending = new AbortController());
      try {
        return await upload("/framing/file/upload", file, mine.signal);
      } finally {
        sending = null;
      }
    }, stem(file.name));
  },
  cancel(): void {
    run?.cancel().catch((error: unknown) => toast({ tone: "danger", text: problemText(error) }));
    sending?.abort();
  },
  /** Why the last picture gave no framing. */
  get failure(): string {
    if (run?.state === "cancelled") return t("targets.file.cancelled");
    return run?.state === "failed" ? problemText(run.error) : "";
  },
};
