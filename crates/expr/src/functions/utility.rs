// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016–2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Sequencer/Logic/SymbolFunctions/UtilityFunctions.cs

use super::{Definition, define};
use crate::Value;

pub(super) const ALL: &[Definition] = &[define("Random", "Utility", 0, Some(0), true, |ctx, _| {
    Ok(Value::Float(ctx.random()))
})];
