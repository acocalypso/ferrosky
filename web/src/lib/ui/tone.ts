// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import type { IconName } from "./icons";
import type { Tone } from "./types";

/** The glyph that carries a tone without relying on colour. */
export const toneIcon: Record<Tone, IconName> = {
  neutral: "info",
  info: "info",
  success: "check",
  warning: "alert",
  danger: "alert",
  attention: "alert",
};
