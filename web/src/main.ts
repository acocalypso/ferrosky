// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// First: removes a pairing link from the address before anything can send a request.
import "./shell/pair";
import { mount } from "svelte";
import { IN_APP } from "$core/daemon";
import { localeReady } from "$core/i18n.svelte";
import { openSecrets } from "$core/secret";

const target = document.getElementById("app");
if (target === null) throw new Error("missing #app");
async function start(host: HTMLElement): Promise<void> {
  await Promise.allSettled([localeReady, IN_APP ? openSecrets() : null]);
  // Loaded last, because the session reads the token on import.
  const { default: App } = await import("./App.svelte");
  mount(App, { target: host });
}
void start(target);
