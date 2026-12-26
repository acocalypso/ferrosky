// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { expect, test } from "vitest";
import { notes } from "./notes";

test("release notes become plain paragraphs", () => {
  const text = "### Added\n\n- **Knobs:** turns are\n  shown, see [the guide](https://x.test).\n- `ferrosky update`\n\nThanks <b>all</b>";
  expect(notes(text)).toEqual([
    { kind: "heading", text: "Added" },
    { kind: "item", text: "Knobs: turns are shown, see the guide." },
    { kind: "item", text: "ferrosky update" },
    { kind: "text", text: "Thanks <b>all</b>" },
  ]);
});
