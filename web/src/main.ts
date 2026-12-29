// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { mount } from "svelte";
import { IN_APP } from "$core/daemon";
import { takeOver } from "$core/handover";
import { localeReady } from "$core/i18n.svelte";
import { reportStarted } from "$core/appUpdate";
import { openSecrets } from "$core/secret";

const target = document.getElementById("app");
if (target === null) throw new Error("missing #app");
takeOver();
async function start(host: HTMLElement): Promise<void> {
  await Promise.allSettled([localeReady, IN_APP ? openSecrets() : null]);
  // Loaded last, because the session reads the token on import.
  const { default: App } = await import("./App.svelte");
  mount(App, { target: host });
  // An older shell has no updater.
  if (IN_APP) reportStarted().catch(() => {});
}
void start(target);
