// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use crate::{Binary, EvalError, MAX_TEXT_BYTES, Unary, Value};
use std::cmp::Ordering;
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

pub(super) fn unary(op: Unary, value: Value) -> Result<Value, EvalError> {
    match (op, value) {
        (Unary::Not, value) => Ok(Value::Bool(!value.to_bool()?)),
        (Unary::Complement, value) => Ok(Value::Unsigned(!value.mask()?)),
        (Unary::Negate, Value::Null) => Ok(Value::Null),
        (Unary::Negate, Value::Int(value)) => Ok(Value::Int(value.wrapping_neg())),
        (Unary::Negate, Value::Long(value)) => Ok(Value::Long(value.wrapping_neg())),
        (Unary::Negate, Value::Bool(_)) => Err(EvalError::Type("numeric operands")),
        (Unary::Negate, value) => Ok(Value::Float(-value.to_number()?)),
    }
}

pub(super) fn binary(op: Binary, left: Value, right: Value) -> Result<Value, EvalError> {
    use Binary as Op;
    match op {
        Op::And => Ok(Value::Bool(left.to_bool()? && right.to_bool()?)),
        Op::Or => Ok(Value::Bool(left.to_bool()? || right.to_bool()?)),
        Op::Equal | Op::Different | Op::Less | Op::LessEqual | Op::Greater | Op::GreaterEqual => {
            let order = compare(&left, &right)?;
            let matches = match op {
                Op::Equal => order == Some(Ordering::Equal),
                Op::Different => order != Some(Ordering::Equal),
                Op::Less => order == Some(Ordering::Less),
                Op::LessEqual => order.is_some_and(Ordering::is_le),
                Op::Greater => order == Some(Ordering::Greater),
                Op::GreaterEqual => order.is_some_and(Ordering::is_ge),
                _ => unreachable!(),
            };
            Ok(Value::Bool(matches))
        }
        Op::MaskAnd | Op::MaskOr | Op::MaskXor => {
            let (left, right) = (left.mask()?, right.mask()?);
            let mask = match op {
                Op::MaskAnd => left & right,
                Op::MaskOr => left | right,
                _ => left ^ right,
            };
            Ok(Value::Unsigned(mask))
        }
        Op::ShiftLeft | Op::ShiftRight => {
            let mask = left.mask()?;
            let count = u32::from_ne_bytes(right.to_int()?.to_ne_bytes());
            Ok(Value::Unsigned(if op == Op::ShiftLeft {
                mask.wrapping_shl(count)
            } else {
                mask.wrapping_shr(count)
            }))
        }
        Op::In | Op::NotIn => Ok(Value::Bool(contains(&left, &right)? != (op == Op::NotIn))),
        Op::Like | Op::NotLike => Ok(Value::Bool(
            like(&left.text()?, &right.text()?)? != (op == Op::NotLike),
        )),
        Op::Divide if matches!((&left, &right), (Value::Null, _) | (_, Value::Null)) => {
            Ok(Value::Null)
        }
        Op::Divide => Ok(Value::Float(left.to_number()? / right.to_number()?)),
        Op::Power => Ok(Value::Float(left.to_number()?.powf(right.to_number()?))),
        Op::Add | Op::Subtract | Op::Multiply | Op::Remainder => arithmetic(op, left, right),
    }
}

fn arithmetic(op: Binary, left: Value, right: Value) -> Result<Value, EvalError> {
    use Binary as Op;
    use Value as V;
    match (left, right) {
        (V::Null, _) | (_, V::Null) => Ok(V::Null),
        (V::Bool(_), _) | (_, V::Bool(_)) => Err(EvalError::Type("numeric operands")),
        (V::Int(left), V::Int(right)) => Ok(V::Int(match op {
            Op::Add => left.wrapping_add(right),
            Op::Subtract => left.wrapping_sub(right),
            Op::Multiply => left.wrapping_mul(right),
            Op::Remainder => left
                .checked_rem(right)
                .ok_or_else(|| remainder_error(right == 0))?,
            _ => unreachable!(),
        })),
        (V::Int(left), V::Long(right)) => long(op, i64::from(left), right),
        (V::Long(left), V::Int(right)) => long(op, left, i64::from(right)),
        (V::Long(left), V::Long(right)) => long(op, left, right),
        (left @ V::Unsigned(_), right) | (left, right @ V::Unsigned(_)) => {
            let (left, right) = (left.mask()?, right.mask()?);
            Ok(V::Unsigned(match op {
                Op::Add => left.wrapping_add(right),
                Op::Subtract => left.wrapping_sub(right),
                Op::Multiply => left.wrapping_mul(right),
                Op::Remainder => left.checked_rem(right).ok_or(EvalError::DivisionByZero)?,
                _ => unreachable!(),
            }))
        }
        (V::Text(left), V::Text(right)) if op == Op::Add => {
            if let (Ok(left), Ok(right)) = (
                V::Text(left.clone()).to_number(),
                V::Text(right.clone()).to_number(),
            ) {
                Ok(V::Float(left + right))
            } else if left.len() + right.len() <= MAX_TEXT_BYTES {
                Ok(V::Text(left + &right))
            } else {
                Err(EvalError::Limit)
            }
        }
        (left, right) => Ok(floating(op, left.to_number()?, right.to_number()?)),
    }
}

fn long(op: Binary, left: i64, right: i64) -> Result<Value, EvalError> {
    Ok(Value::Long(match op {
        Binary::Add => left.wrapping_add(right),
        Binary::Subtract => left.wrapping_sub(right),
        Binary::Multiply => left.wrapping_mul(right),
        Binary::Remainder => left
            .checked_rem(right)
            .ok_or_else(|| remainder_error(right == 0))?,
        _ => unreachable!(),
    }))
}

fn floating(op: Binary, left: f64, right: f64) -> Value {
    Value::Float(match op {
        Binary::Add => left + right,
        Binary::Subtract => left - right,
        Binary::Multiply => left * right,
        Binary::Remainder => left % right,
        _ => unreachable!(),
    })
}

fn remainder_error(zero: bool) -> EvalError {
    if zero {
        EvalError::DivisionByZero
    } else {
        EvalError::Range("integer remainder")
    }
}

fn compare(left: &Value, right: &Value) -> Result<Option<Ordering>, EvalError> {
    use Value as V;
    let order = match (left, right) {
        (V::Null, V::Null) => Ordering::Equal,
        (V::Null, _) => Ordering::Less,
        (_, V::Null) => Ordering::Greater,
        (V::Text(left), V::Text(right)) => compare_text(left, right),
        (V::DateTime(left), V::DateTime(right)) => left.cmp(right),
        (V::Duration(left), V::Duration(right)) | (V::Long(left), V::Long(right)) => {
            left.cmp(right)
        }
        (V::Int(left), V::Int(right)) => left.cmp(right),
        (V::Int(left), V::Long(right)) => i64::from(*left).cmp(right),
        (V::Long(left), V::Int(right)) => left.cmp(&i64::from(*right)),
        (V::Unsigned(_), _) | (_, V::Unsigned(_)) => left.mask()?.cmp(&right.mask()?),
        (V::Bool(_), V::Bool(_) | V::Text(_)) | (V::Text(_), V::Bool(_)) => {
            left.to_bool()?.cmp(&right.to_bool()?)
        }
        (left, right) => return Ok(left.to_number()?.partial_cmp(&right.to_number()?)),
    };
    Ok(Some(order))
}

fn compare_text(left: &str, right: &str) -> Ordering {
    let left: Vec<_> = left.nfd().collect();
    let right: Vec<_> = right.nfd().collect();
    let primary = |c: &char| !is_combining_mark(*c);
    left.iter()
        .filter(|c| primary(c))
        .flat_map(|c| c.to_lowercase())
        .cmp(
            right
                .iter()
                .filter(|c| primary(c))
                .flat_map(|c| c.to_lowercase()),
        )
        .then_with(|| {
            left.iter()
                .flat_map(|c| c.to_lowercase())
                .cmp(right.iter().flat_map(|c| c.to_lowercase()))
        })
        .then_with(|| {
            left.iter()
                .map(|c| (c.is_uppercase(), c))
                .cmp(right.iter().map(|c| (c.is_uppercase(), c)))
        })
}

fn contains(left: &Value, right: &Value) -> Result<bool, EvalError> {
    match right {
        Value::Text(text) => Ok(text.contains(&left.text()?)),
        Value::List(items) => {
            for item in items {
                if compare(left, item)? == Some(Ordering::Equal) {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        Value::Null => Err(EvalError::Type("a non-null membership operand")),
        right => Ok(compare(left, right)? == Some(Ordering::Equal)),
    }
}

fn like(input: &str, pattern: &str) -> Result<bool, EvalError> {
    // Work on UTF-16 code units as the reference does. Bound both the state and work.
    let input: Vec<u16> = input.encode_utf16().collect();
    let pattern: Vec<u16> = pattern.encode_utf16().collect();
    if (input.len() + 1).saturating_mul(pattern.len() + 1) > 1_000_000 {
        return Err(EvalError::Limit);
    }
    let mut previous = vec![false; input.len() + 1];
    let mut current = previous.clone();
    previous[0] = true;
    let mut pattern = pattern.into_iter();
    while let Some(mut symbol) = pattern.next() {
        let escaped = symbol == u16::from(b'\\');
        if escaped {
            symbol = pattern.next().unwrap_or(symbol);
        }
        let many = !escaped && symbol == u16::from(b'%');
        let single = !escaped && symbol == u16::from(b'_');
        current[0] = many && previous[0];
        for (index, &unit) in input.iter().enumerate() {
            current[index + 1] = if many {
                previous[index + 1] || current[index]
            } else {
                previous[index] && (symbol == unit || single)
            };
        }
        std::mem::swap(&mut previous, &mut current);
    }
    Ok(previous[input.len()])
}
