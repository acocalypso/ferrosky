// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
import type { Schemas } from "./api";

/** Whether the observing site is still the one a new profile starts with. */
export const isDefaultSite = (site: Partial<Schemas["SiteSettings"]>): boolean =>
  site.name === "Backyard" && site.latitudeDeg === 48.137 && site.longitudeDeg === 11.575;
