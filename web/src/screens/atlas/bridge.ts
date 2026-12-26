// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// How the sky atlas gets its pictures: from the daemon, through the API client, so the token
// stays in a header. `vite.config.ts` puts these two in place of `fetch` and `Image` in the
// atlas module that loads.

import { ApiProblem, image } from "$core/api";

/**
 * The address space the atlas sees. Nothing is ever requested from it. The atlas keeps tiles in
 * the browser under these names, so they must not depend on the daemon's address, and it treats
 * `.local` as reachable without internet.
 */
export const ORIGIN = "https://atlas.ferrosky.local";

export const surveyUrl = (id: string): string => `${ORIGIN}/surveys/${id}`;
export const landscapeUrl = (id: string): string => `${ORIGIN}/landscapes/${id}`;

const ID = "([a-z0-9_-]+)";
const ROUTES: readonly [RegExp, (...parts: string[]) => string][] = [
  [new RegExp(`^/surveys/${ID}/Norder(\\d+)/Dir(\\d+)/Npix(\\d+)\\.jpg$`), (id, order, dir, n) => `/surveys/${id}/tiles/${order}/${dir}/${n}.jpg`],
  [new RegExp(`^/surveys/${ID}/Norder3/Allsky\\.jpg$`), (id) => `/surveys/${id}/allsky`],
  [new RegExp(`^/landscapes/${ID}/properties$`), (id) => `/landscapes/${id}/properties`],
  [new RegExp(`^/landscapes/${ID}/Norder0/Dir0/Npix(\\d+)\\.png$`), (id, n) => `/landscapes/${id}/tiles/0/${n}`],
];

/** The API path of an atlas address, or `null` for anything else. */
export function apiPath(url: string): string | null {
  if (!url.startsWith(`${ORIGIN}/`)) return null;
  const path = url.slice(ORIGIN.length);
  for (const [pattern, build] of ROUTES) {
    const match = pattern.exec(path);
    if (match) return build(...match.slice(1));
  }
  return null;
}

/** `fetch` of the atlas: daemon pictures only. */
export async function atlasFetch(url: string, init?: { signal?: AbortSignal | null }): Promise<Response> {
  const path = apiPath(url);
  if (path === null) throw new TypeError(`not a picture of the daemon: ${url}`);
  try {
    return new Response(await image(path, init?.signal ?? undefined));
  } catch (error) {
    if (!(error instanceof ApiProblem)) throw error;
    if (error.status < 200 || error.status > 599) throw new TypeError(error.message);
    return new Response(null, { status: error.status });
  }
}

/** `Image` of the atlas: an `<img>` that loads daemon pictures as a blob. */
export const AtlasImage = function (): HTMLImageElement {
  const element = document.createElement("img");
  let controller: AbortController | null = null;
  Object.defineProperty(element, "src", {
    get: () => element.getAttribute("src") ?? "",
    set(value: string) {
      controller?.abort();
      controller = null;
      const path = apiPath(value);
      if (path === null) {
        element.setAttribute("src", value);
        return;
      }
      const mine = (controller = new AbortController());
      image(path, mine.signal).then(
        (blob) => {
          if (mine.signal.aborted) return;
          const url = URL.createObjectURL(blob);
          const free = () => URL.revokeObjectURL(url);
          element.addEventListener("load", free, { once: true });
          element.addEventListener("error", free, { once: true });
          element.setAttribute("src", url);
        },
        () => {
          if (!mine.signal.aborted) element.dispatchEvent(new Event("error"));
        },
      );
    },
  });
  return element;
} as unknown as new () => HTMLImageElement;
