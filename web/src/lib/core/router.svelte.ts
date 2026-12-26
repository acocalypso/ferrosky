// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

// Hash routes: `#/targets/M%2031?tab=chart`.

export interface Route {
  /** Always starts with `/`, without query or trailing slash. */
  readonly path: string;
  readonly segments: readonly string[];
  readonly query: URLSearchParams;
}

function parse(hash: string): Route {
  // Anything else (`#pair=...`) is not a route.
  const text = hash.startsWith("#/") ? hash.slice(1) : "/";
  const mark = text.indexOf("?");
  const segments = (mark < 0 ? text : text.slice(0, mark)).split("/").filter(Boolean).map(decode);
  return {
    path: `/${segments.join("/")}`,
    segments,
    query: new URLSearchParams(mark < 0 ? "" : text.slice(mark + 1)),
  };
}

function decode(segment: string): string {
  try {
    return decodeURIComponent(segment);
  } catch {
    return segment;
  }
}

let current = $state.raw(parse(globalThis.location.hash));
const update = () => (current = parse(globalThis.location.hash));
globalThis.addEventListener("hashchange", update);

/** The current route. */
export const route = {
  get path() {
    return current.path;
  },
  get segments() {
    return current.segments;
  },
  get query() {
    return current.query;
  },
  /** Parameters when the path matches `pattern` (e.g. `/targets/:id`), else `null`. */
  match(pattern: string): Record<string, string> | null {
    const parts = pattern.split("/").filter(Boolean);
    if (parts.length !== current.segments.length) return null;
    const params: Record<string, string> = {};
    for (const [i, part] of parts.entries()) {
      const value = current.segments[i] as string;
      if (part.startsWith(":")) params[part.slice(1)] = value;
      else if (part !== value) return null;
    }
    return params;
  },
};

/** Go to `path` (with optional `?query`); `replace` keeps the history entry. */
export function navigate(path: string, options: { replace?: boolean } = {}): void {
  const hash = `#${path.startsWith("/") ? path : `/${path}`}`;
  if (options.replace) history.replaceState(history.state, "", hash);
  else globalThis.location.hash = hash;
  update();
}
