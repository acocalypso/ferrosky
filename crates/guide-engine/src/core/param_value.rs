// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Loosely typed parameter values (the C# `Dictionary<string, object?>` of coach findings,
//! statuses and incident diagnoses).
//!
//! C# stores `double`, `int`, `string`, `bool` or `null` boxed in `object`; [`ParamValue`] is the
//! closed set. Serialized as plain JSON values; a JSON number reads back as [`ParamValue::Double`]
//! like C# `FileCoachReportStore.Normalize` (numbers become doubles).

use std::collections::BTreeMap;
use std::fmt;

use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// One parameter value.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum ParamValue {
    /// C# `null`.
    #[default]
    Null,
    /// C# `bool`.
    Bool(bool),
    /// C# `int` or `long`.
    Int(i64),
    /// C# `double` (or `float`).
    Double(f64),
    /// C# `string`.
    String(String),
}

/// Named parameters (C# `Dictionary<string, object?>`). Ordered by key, not by insertion as the
/// C# dictionary enumerates; nothing depends on the order.
pub type ParamMap = BTreeMap<String, ParamValue>;

impl ParamValue {
    /// True for [`ParamValue::Null`].
    #[must_use]
    pub fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }

    /// The value when it is a `bool`.
    #[must_use]
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    /// The value when it is a string.
    #[must_use]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s),
            _ => None,
        }
    }

    /// The value as a double when it is a number.
    #[must_use]
    #[allow(
        clippy::cast_precision_loss,
        reason = "C# Convert.ToDouble semantics for boxed integers"
    )]
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Int(i) => Some(*i as f64),
            Self::Double(d) => Some(*d),
            _ => None,
        }
    }
}

impl From<bool> for ParamValue {
    fn from(v: bool) -> Self {
        Self::Bool(v)
    }
}

impl From<i32> for ParamValue {
    fn from(v: i32) -> Self {
        Self::Int(i64::from(v))
    }
}

impl From<i64> for ParamValue {
    fn from(v: i64) -> Self {
        Self::Int(v)
    }
}

impl From<f64> for ParamValue {
    fn from(v: f64) -> Self {
        Self::Double(v)
    }
}

impl From<&str> for ParamValue {
    fn from(v: &str) -> Self {
        Self::String(v.to_owned())
    }
}

impl From<String> for ParamValue {
    fn from(v: String) -> Self {
        Self::String(v)
    }
}

impl<T: Into<ParamValue>> From<Option<T>> for ParamValue {
    fn from(v: Option<T>) -> Self {
        v.map_or(Self::Null, Into::into)
    }
}

impl Serialize for ParamValue {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Null => s.serialize_none(),
            Self::Bool(b) => s.serialize_bool(*b),
            Self::Int(i) => s.serialize_i64(*i),
            Self::Double(d) => s.serialize_f64(*d),
            Self::String(v) => s.serialize_str(v),
        }
    }
}

struct ParamVisitor;

impl<'de> Visitor<'de> for ParamVisitor {
    type Value = ParamValue;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a number, string, bool or null")
    }

    fn visit_bool<E: de::Error>(self, v: bool) -> Result<ParamValue, E> {
        Ok(ParamValue::Bool(v))
    }

    #[allow(
        clippy::cast_precision_loss,
        reason = "C# JsonElement.GetDouble: every JSON number reads back as a double"
    )]
    fn visit_i64<E: de::Error>(self, v: i64) -> Result<ParamValue, E> {
        Ok(ParamValue::Double(v as f64))
    }

    #[allow(
        clippy::cast_precision_loss,
        reason = "C# JsonElement.GetDouble: every JSON number reads back as a double"
    )]
    fn visit_u64<E: de::Error>(self, v: u64) -> Result<ParamValue, E> {
        Ok(ParamValue::Double(v as f64))
    }

    fn visit_f64<E: de::Error>(self, v: f64) -> Result<ParamValue, E> {
        Ok(ParamValue::Double(v))
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<ParamValue, E> {
        Ok(ParamValue::String(v.to_owned()))
    }

    fn visit_string<E: de::Error>(self, v: String) -> Result<ParamValue, E> {
        Ok(ParamValue::String(v))
    }

    fn visit_unit<E: de::Error>(self) -> Result<ParamValue, E> {
        Ok(ParamValue::Null)
    }

    fn visit_none<E: de::Error>(self) -> Result<ParamValue, E> {
        Ok(ParamValue::Null)
    }

    fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<ParamValue, D::Error> {
        d.deserialize_any(self)
    }

    // C# FromJson: arrays and objects become null.
    fn visit_seq<A: de::SeqAccess<'de>>(self, mut seq: A) -> Result<ParamValue, A::Error> {
        while seq.next_element::<de::IgnoredAny>()?.is_some() {}
        Ok(ParamValue::Null)
    }

    fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<ParamValue, A::Error> {
        while map
            .next_entry::<de::IgnoredAny, de::IgnoredAny>()?
            .is_some()
        {}
        Ok(ParamValue::Null)
    }
}

impl<'de> Deserialize<'de> for ParamValue {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(ParamVisitor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_read_back_as_doubles() {
        let mut p = ParamMap::new();
        p.insert("i".into(), 3.into());
        p.insert("d".into(), 0.5.into());
        p.insert("s".into(), "x".into());
        p.insert("b".into(), true.into());
        p.insert("n".into(), ParamValue::Null);
        let json = serde_json::to_string(&p).unwrap();
        assert_eq!(json, r#"{"b":true,"d":0.5,"i":3,"n":null,"s":"x"}"#);
        let back: ParamMap = serde_json::from_str(&json).unwrap();
        assert_eq!(back["i"], ParamValue::Double(3.0));
        assert_eq!(back["n"], ParamValue::Null);
        assert_eq!(back["s"].as_str(), Some("x"));
    }
}
