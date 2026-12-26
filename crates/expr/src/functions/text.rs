// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016–2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Sequencer/Logic/SymbolFunctions/StringFunctions.cs

use super::{Apply, Definition, define};
use crate::{Arguments, EvalError, MAX_TEXT_BYTES, Value};

const fn fixed(name: &'static str, arity: usize, apply: Apply) -> Definition {
    define(name, "String", arity, Some(arity), false, apply)
}

pub(super) const ALL: &[Definition] = &[
    fixed("StartsWith", 2, |_, a| {
        Ok(Value::Bool(text(a, 0)?.starts_with(&text(a, 1)?)))
    }),
    fixed("StrLength", 1, |_, a| {
        let Value::Text(value) = a.evaluate(0)? else {
            return Ok(Value::Int(-1));
        };
        let len = i32::try_from(value.encode_utf16().count()).map_err(|_| EvalError::Limit)?;
        Ok(Value::Int(len))
    }),
    fixed("StrConcat", 2, |_, a| {
        let (left, right) = (text(a, 0)?, text(a, 1)?);
        if left.len() + right.len() > MAX_TEXT_BYTES {
            return Err(EvalError::Limit);
        }
        Ok(Value::Text(left + &right))
    }),
    fixed("StrAtPos", 2, |_, a| {
        let value = text(a, 0)?;
        let index = a.evaluate(1).and_then(|v| v.to_int());
        if index == Err(EvalError::Limit) {
            return Err(EvalError::Limit);
        }
        let unit = index
            .ok()
            .and_then(|index| usize::try_from(index).ok())
            .and_then(|index| value.encode_utf16().nth(index));
        Ok(Value::Text(unit.map_or_else(String::new, |unit| {
            String::from_utf16_lossy(&[unit])
        })))
    }),
    fixed("Contains", 2, |_, a| {
        Ok(Value::Bool(text(a, 0)?.contains(&text(a, 1)?)))
    }),
    fixed("EndsWith", 2, |_, a| {
        Ok(Value::Bool(text(a, 0)?.ends_with(&text(a, 1)?)))
    }),
    define("Substring", "String", 2, Some(3), false, |_, a| {
        substring(a)
    }),
    fixed("ToLower", 1, |_, a| {
        Ok(Value::Text(change_case(&text(a, 0)?, char::to_lowercase)))
    }),
    fixed("ToUpper", 1, |_, a| {
        Ok(Value::Text(change_case(&text(a, 0)?, char::to_uppercase)))
    }),
];

fn change_case<I: Iterator<Item = char>>(value: &str, transform: impl Fn(char) -> I) -> String {
    value
        .chars()
        .map(|original| {
            let mut mapped = transform(original);
            let first = mapped.next().unwrap_or(original);
            if mapped.next().is_none() {
                first
            } else {
                original
            }
        })
        .collect()
}

fn text(args: &mut Arguments<'_>, index: usize) -> Result<String, EvalError> {
    args.evaluate(index)?.text()
}

fn substring(args: &mut Arguments<'_>) -> Result<Value, EvalError> {
    let units: Vec<_> = text(args, 0)?.encode_utf16().collect();
    let start = args.evaluate(1)?.to_int()?;
    let Ok(start) = usize::try_from(start) else {
        return Ok(Value::Text(String::new()));
    };
    if start > units.len() {
        return Ok(Value::Text(String::new()));
    }
    let end = if args.len() == 2 {
        units.len()
    } else {
        let Ok(count) = usize::try_from(args.evaluate(2)?.to_int()?) else {
            return Ok(Value::Text(String::new()));
        };
        start + count
    };
    Ok(Value::Text(
        units
            .get(start..end)
            .map_or_else(String::new, String::from_utf16_lossy),
    ))
}
