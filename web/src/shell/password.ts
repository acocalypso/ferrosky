// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

/** What is wrong with a new password: it breaks the daemon's rules, or the repetition differs. */
export function passwordProblem(password: string, repeated: string): "rules" | "different" | null {
  // The daemon counts characters, not UTF-16 units, and refuses control characters.
  if ([...password].length < 8 || new TextEncoder().encode(password).length > 256 || /\p{Cc}/u.test(password)) {
    return "rules";
  }
  return password === repeated ? null : "different";
}
