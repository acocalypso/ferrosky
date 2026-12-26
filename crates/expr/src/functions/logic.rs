// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016–2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Sequencer/Logic/SymbolFunctions/LogicFunctions.cs

use super::{Definition, define};
use crate::Value;

pub(super) const ALL: &[Definition] = &[
    define("In", "Logic", 2, None, false, |_, args| {
        let first = args.evaluate(0)?;
        for index in 1..args.len() {
            let other = args.evaluate(index)?;
            let equal = if first.is_numeric() && other.is_numeric() {
                let (left, right) = (first.to_number()?, other.to_number()?);
                left.partial_cmp(&right)
                    .is_some_and(std::cmp::Ordering::is_eq)
                    || (left.is_nan() && right.is_nan())
            } else {
                first == other
            };
            if equal {
                return Ok(Value::Bool(true));
            }
        }
        Ok(Value::Bool(false))
    }),
    define("If", "Logic", 3, Some(3), false, |_, args| {
        let selected = if args.evaluate(0)?.to_bool()? { 1 } else { 2 };
        args.evaluate(selected)
    }),
    define("Ifs", "Logic", 3, None, false, |_, args| {
        let fallback = args.len() - 1;
        for index in (0..fallback).step_by(2) {
            if args.evaluate(index)?.to_bool()? {
                return args.evaluate(index + 1);
            }
        }
        args.evaluate(fallback)
    }),
    define("Defined", "Logic", 1, Some(1), true, |context, args| {
        let name = args.evaluate(0)?.text()?;
        Ok(Value::Bool(context.symbol(&name).is_some()))
    }),
    define("Not", "Logic", 1, Some(1), false, |_, args| {
        Ok(Value::Bool(!args.evaluate(0)?.to_bool()?))
    }),
];
