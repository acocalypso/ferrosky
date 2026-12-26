// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use crate::{EvalError, MAX_DEPTH, MAX_NODES, MAX_TEXT_BYTES};
use jiff::civil::DateTime;

/// An evaluated `NCalc` value. Integer widths matter for arithmetic and overflow.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    /// A null value supplied by a symbol provider.
    Null,
    /// A Boolean value.
    Bool(bool),
    /// A signed 32-bit integer.
    Int(i32),
    /// A signed 64-bit integer.
    Long(i64),
    /// An unsigned 64-bit value produced by bitwise operators.
    Unsigned(u64),
    /// A double-precision floating point value.
    Float(f64),
    /// Text.
    Text(String),
    /// Calendar date and local wall time.
    DateTime(DateTime),
    /// Duration in signed 100 ns ticks.
    Duration(i64),
    /// A parenthesized list.
    List(Vec<Value>),
}

impl Value {
    pub(super) fn bounded(self) -> Result<Self, EvalError> {
        let mut nodes = MAX_NODES;
        let mut bytes = MAX_TEXT_BYTES;
        self.check_size(&mut nodes, &mut bytes, 0)?;
        Ok(self)
    }

    fn check_size(
        &self,
        nodes: &mut usize,
        bytes: &mut usize,
        depth: usize,
    ) -> Result<(), EvalError> {
        if *nodes == 0 || depth >= MAX_DEPTH {
            return Err(EvalError::Limit);
        }
        *nodes -= 1;
        match self {
            Self::Text(text) => {
                *bytes = bytes.checked_sub(text.len()).ok_or(EvalError::Limit)?;
            }
            Self::List(items) => {
                for item in items {
                    item.check_size(nodes, bytes, depth + 1)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Convert a numeric parameter, Boolean or numeric string using invariant culture.
    pub fn to_number(&self) -> Result<f64, EvalError> {
        match self {
            Self::Null => Ok(0.0),
            Self::Bool(value) => Ok(f64::from(u8::from(*value))),
            Self::Int(value) => Ok(f64::from(*value)),
            Self::Long(value) => Ok(*value as f64),
            Self::Unsigned(value) => Ok(*value as f64),
            Self::Float(value) => Ok(*value),
            Self::Text(value) => parse_number(value),
            _ => Err(EvalError::Type("a number")),
        }
    }

    /// Convert a condition using `NCalc`'s Boolean conversion.
    pub fn to_bool(&self) -> Result<bool, EvalError> {
        match self {
            Self::Null => Ok(false),
            Self::Bool(value) => Ok(*value),
            Self::Text(value) if value.trim().eq_ignore_ascii_case("true") => Ok(true),
            Self::Text(value) if value.trim().eq_ignore_ascii_case("false") => Ok(false),
            Self::Text(_) => Err(EvalError::Type("a Boolean")),
            _ => self.to_number().map(|value| value != 0.0),
        }
    }

    pub(super) fn to_int(&self) -> Result<i32, EvalError> {
        if let Self::Text(text) = self {
            return text
                .trim()
                .parse()
                .map_err(|_| EvalError::Type("an integer"));
        }
        let value = self.to_number()?.round_ties_even();
        if (f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&value) {
            Ok(value as i32)
        } else {
            Err(EvalError::Range("integer"))
        }
    }

    #[expect(
        clippy::cast_sign_loss,
        reason = "floating-point masks are range-checked"
    )]
    pub(super) fn mask(&self) -> Result<u64, EvalError> {
        match self {
            Self::Int(value) => u64::try_from(*value),
            Self::Long(value) => u64::try_from(*value),
            Self::Unsigned(value) => return Ok(*value),
            Self::Text(value) => {
                return value
                    .trim()
                    .parse()
                    .map_err(|_| EvalError::Type("an unsigned integer"));
            }
            _ => {
                let value = self.to_number()?.round_ties_even();
                if (0.0..18_446_744_073_709_551_616.0).contains(&value) {
                    return Ok(value as u64);
                }
                return Err(EvalError::Range("unsigned integer"));
            }
        }
        .map_err(|_| EvalError::Range("unsigned integer"))
    }

    pub(super) fn text(&self) -> Result<String, EvalError> {
        Ok(match self {
            Self::Null => String::new(),
            Self::Bool(value) => if *value { "True" } else { "False" }.to_owned(),
            Self::Text(value) => value.clone(),
            Self::Int(value) => value.to_string(),
            Self::Long(value) => value.to_string(),
            Self::Unsigned(value) => value.to_string(),
            Self::Float(value) => format_float(*value),
            Self::DateTime(value) => value.strftime("%m/%d/%Y %H:%M:%S").to_string(),
            Self::Duration(_) | Self::List(_) => return Err(EvalError::Type("text")),
        })
    }

    pub(super) fn is_numeric(&self) -> bool {
        matches!(
            self,
            Self::Int(_) | Self::Long(_) | Self::Unsigned(_) | Self::Float(_)
        )
    }
}

fn format_float(value: f64) -> String {
    if value.is_infinite() {
        return if value.is_sign_positive() {
            "Infinity"
        } else {
            "-Infinity"
        }
        .to_owned();
    }
    let magnitude = value.abs();
    if value != 0.0 && value.is_finite() && !(1e-4..1e17).contains(&magnitude) {
        let scientific = format!("{value:E}");
        if let Some((mantissa, exponent)) = scientific.split_once('E')
            && let Ok(exponent) = exponent.parse::<i32>()
        {
            return format!("{mantissa}E{exponent:+03}");
        }
    }
    value.to_string()
}

fn parse_number(value: &str) -> Result<f64, EvalError> {
    let value = value.trim();
    if value.contains(',') {
        // Invariant-culture doubles use comma as their group separator.
        return value
            .replace(',', "")
            .parse()
            .map_err(|_| EvalError::Type("a number"));
    }
    value.parse().map_err(|_| EvalError::Type("a number"))
}

macro_rules! from_value {
    ($input:ty, $variant:ident) => {
        impl From<$input> for Value {
            fn from(value: $input) -> Self {
                Self::$variant(value)
            }
        }
    };
}

from_value!(bool, Bool);
from_value!(i32, Int);
from_value!(i64, Long);
from_value!(u64, Unsigned);
from_value!(f64, Float);
from_value!(String, Text);

impl From<&str> for Value {
    fn from(value: &str) -> Self {
        Self::Text(value.to_owned())
    }
}
