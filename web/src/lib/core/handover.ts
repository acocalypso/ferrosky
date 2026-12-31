// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// Switching to another Ferrosky instance on the same computer. The app only changes the address;
// a browser opens the page of the other instance, which has a storage of its own. The credential
// travels in the fragment of that address: browsers do not send it to the server.

import type { Schemas } from "./api";
import { daemonUrl, IN_APP, setDaemonUrl } from "./daemon";
import { storeToken } from "./secret";

const MARK = "#access=";

function keep(daemon: string, token: string): void {
  storeToken(JSON.stringify({ daemon, token, paired: true }));
}

/** The address of the instance on `port` of the computer this page talks to. */
export function siblingUrl(port: number): string {
  const url = new URL(daemonUrl());
  url.port = String(port);
  return url.origin + url.pathname.replace(/\/$/, "");
}

/**
 * Go to `page` of another instance, by default to its first one. Without a credential it asks for
 * the password.
 */
export function openInstance(access: Schemas["InstanceAccessDto"], page = ""): void {
  const url = siblingUrl(access.port);
  const token = access.client?.token;
  if (IN_APP) {
    if (token) keep(url, token);
    setDaemonUrl(url);
    location.hash = `#/${page}`;
    return;
  }
  location.assign(`${url}/${token ? `${MARK}${token}/${page}` : `#/${page}`}`);
}

/** Take the credential out of the address, before anything reads the storage or the route. */
export function takeOver(): void {
  if (IN_APP || !location.hash.startsWith(MARK)) return;
  const [token = "", page = ""] = location.hash.slice(MARK.length).split("/");
  history.replaceState(null, "", `#/${/^[a-z]*$/.test(page) ? page : ""}`);
  if (/^fsk_\w+$/.test(token)) keep(daemonUrl(), token);
}
