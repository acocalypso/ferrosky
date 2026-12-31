// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { describe, expect, it } from "vitest";
import { t } from "./i18n.svelte";
import { occupiedText } from "./occupied.svelte";

describe("a running sequence", () => {
  it("keeps other starts away and says so", () => {
    expect(occupiedText([{ kind: "livestack.run" }])).toBeUndefined();
    expect(occupiedText([{ kind: "flats.run" }])).toBe(t("core.occupied.flats"));
    expect(occupiedText([{ kind: "flats.run" }, { kind: "sequence.run" }])).toBe(t("core.occupied.sequence"));
    expect(t("core.occupied.sequence")).not.toContain("core.");
  });
});
