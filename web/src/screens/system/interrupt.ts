// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { ApiProblem } from "$core/api";
import { t } from "$core/i18n.svelte";
import { confirm } from "$ui";

/** Run `work`; when an instance is working, ask whether to interrupt it. Resolves `false` for no. */
export async function unlessBusy(work: (force: boolean) => Promise<unknown>): Promise<boolean> {
  try {
    await work(false);
    return true;
  } catch (error) {
    if (!(error instanceof ApiProblem) || error.reason !== "instance-busy") throw error;
    const name = String(error.args?.instance ?? "");
    const yes = await confirm({
      title: t("system.inst.busyAsk", { name }),
      message: t("system.inst.busyText"),
      confirmLabel: t("system.inst.anyway"),
      cancelLabel: t("system.cancel"),
      closeLabel: t("system.close"),
      danger: true,
    });
    if (yes) await work(true);
    return yes;
  }
}
