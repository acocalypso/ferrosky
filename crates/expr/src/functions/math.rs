// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016–2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Sequencer/Logic/SymbolFunctions/MathFunctions.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Astrometry/AstroUtil.cs

use super::{Apply, Definition, define};
use crate::{Arguments, EvalError, Value};
use std::f64::consts::PI;

const fn fixed(name: &'static str, arity: usize, apply: Apply) -> Definition {
    define(name, "Math", arity, Some(arity), false, apply)
}

macro_rules! unary {
    ($name:literal, $method:ident) => {
        fixed($name, 1, |_, a| Ok(Value::Float(number(a, 0)?.$method())))
    };
}

pub(super) const ALL: &[Definition] = &[
    unary!("Abs", abs),
    unary!("Acos", acos),
    unary!("Asin", asin),
    unary!("Atan", atan),
    define("Avg", "Math", 1, None, false, |_, a| {
        Ok(Value::Float(sum(a)? / a.len() as f64))
    }),
    unary!("Ceiling", ceil),
    unary!("Cos", cos),
    unary!("Exp", exp),
    unary!("Floor", floor),
    fixed("IEEERemainder", 2, |_, a| {
        Ok(Value::Float(libm::remainder(number(a, 0)?, number(a, 1)?)))
    }),
    unary!("Ln", ln),
    fixed("Log", 2, |_, a| {
        let value = number(a, 0)?;
        let base = number(a, 1)?;
        let is_one = |x: f64| x.to_bits() == 1.0_f64.to_bits();
        let out = if is_one(base) || (!is_one(value) && (base == 0.0 || base == f64::INFINITY)) {
            f64::NAN
        } else {
            value.ln() / base.ln()
        };
        Ok(Value::Float(out))
    }),
    unary!("Log10", log10),
    fixed("Max", 2, |_, a| {
        let (left, right) = (number(a, 0)?, number(a, 1)?);
        Ok(Value::Float(if left.is_nan() || right.is_nan() {
            f64::NAN
        } else if left == 0.0 && right == 0.0 {
            if left.is_sign_negative() && right.is_sign_negative() {
                -0.0
            } else {
                0.0
            }
        } else {
            left.max(right)
        }))
    }),
    fixed("Min", 2, |_, a| {
        let (left, right) = (number(a, 0)?, number(a, 1)?);
        Ok(Value::Float(if left.is_nan() || right.is_nan() {
            f64::NAN
        } else if left == 0.0 && right == 0.0 {
            if left.is_sign_negative() || right.is_sign_negative() {
                -0.0
            } else {
                0.0
            }
        } else {
            left.min(right)
        }))
    }),
    fixed("Pow", 2, |_, a| {
        Ok(Value::Float(number(a, 0)?.powf(number(a, 1)?)))
    }),
    define("Round", "Math", 1, Some(2), false, |_, a| round(a)),
    fixed("Sign", 1, |_, a| {
        let input = number(a, 0)?;
        let sign = input
            .partial_cmp(&0.0)
            .ok_or(EvalError::Range("sign input"))?;
        Ok(Value::Int(sign as i32))
    }),
    unary!("Sin", sin),
    unary!("Sqrt", sqrt),
    unary!("Tan", tan),
    unary!("Truncate", trunc),
    fixed("Mod", 2, |_, a| {
        let (left, right) = (number(a, 0)?, number(a, 1)?);
        let mut remainder = left % right;
        if remainder < 0.0 && right > 0.0 {
            remainder += right;
        }
        Ok(Value::Float(remainder))
    }),
    fixed("Clamp", 3, |_, a| {
        let (value, low, high) = (number(a, 0)?, number(a, 1)?, number(a, 2)?);
        if low > high {
            return Err(EvalError::Range("clamp interval"));
        }
        Ok(Value::Float(if value < low {
            low
        } else if value > high {
            high
        } else {
            value
        }))
    }),
    fixed("Between", 3, |_, a| {
        let (value, low, high) = (number(a, 0)?, number(a, 1)?, number(a, 2)?);
        Ok(Value::Bool(value >= low && value <= high))
    }),
    fixed("Deg", 1, |_, a| {
        Ok(Value::Float(number(a, 0)? * (180.0 / PI)))
    }),
    fixed("Rad", 1, |_, a| {
        Ok(Value::Float((PI / 180.0) * number(a, 0)?))
    }),
    define("Sum", "Math", 1, None, false, |_, a| {
        Ok(Value::Float(sum(a)?))
    }),
];

fn number(args: &mut Arguments<'_>, index: usize) -> Result<f64, EvalError> {
    args.evaluate(index)?.to_number()
}

fn sum(args: &mut Arguments<'_>) -> Result<f64, EvalError> {
    (0..args.len()).try_fold(0.0, |sum, index| Ok(sum + number(args, index)?))
}

fn round(args: &mut Arguments<'_>) -> Result<Value, EvalError> {
    let value = number(args, 0)?;
    let digits = if args.len() == 1 {
        0
    } else {
        args.evaluate(1)?.to_int()?
    };
    if !(0..=15).contains(&digits) {
        return Err(EvalError::Range("rounding precision"));
    }
    Ok(Value::Float(if value.abs() < 1e16 {
        let factor = 10.0_f64.powi(digits);
        (value * factor).round_ties_even() / factor
    } else {
        value
    }))
}
