// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import type { Schemas } from "$core/api";

/** What the detail view shows: a catalogue object, a saved target or typed coordinates. */
export interface Target {
  key: string;
  name: string;
  raDeg: number;
  decDeg: number;
  /** Set when the daemon can forecast it. */
  catalogId?: string;
  object?: Schemas["CatalogObjectDto"];
  favorite?: Schemas["TargetFavorite"];
  rotationDeg?: number | null;
}
