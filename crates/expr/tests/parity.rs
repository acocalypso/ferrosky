// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use ferrosky_expr::{
    Arguments, Context, EvalError, Expression, MAX_SOURCE_BYTES, Value, functions,
};
use jiff::tz::TimeZone;
use serde::Deserialize;
use serde_json::Value as Json;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Deserialize)]
struct Fixture {
    oracle: Oracle,
    cases: Vec<Case>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Oracle {
    ncalc: String,
    time_zone: String,
}

#[derive(Deserialize)]
struct Case {
    id: String,
    expression: String,
    #[serde(default)]
    symbols: BTreeMap<String, Json>,
    expected: Expected,
}

#[derive(Debug, Deserialize)]
struct Expected {
    kind: String,
    #[serde(default)]
    value: Json,
}

struct FixtureContext {
    symbols: BTreeMap<String, Value>,
    time_zone: TimeZone,
}

impl Context for FixtureContext {
    fn symbol(&self, name: &str) -> Option<Value> {
        self.symbols.get(name).cloned()
    }

    fn time_zone(&self) -> TimeZone {
        self.time_zone.clone()
    }
}

fn input(value: Json) -> Value {
    match value {
        Json::Null => Value::Null,
        Json::Bool(value) => Value::Bool(value),
        Json::String(value) => Value::Text(value),
        Json::Number(value) => {
            if let Some(value) = value.as_i64() {
                i32::try_from(value).map_or(Value::Long(value), Value::Int)
            } else {
                Value::Float(value.as_f64().expect("representable fixture number"))
            }
        }
        other => panic!("unsupported fixture symbol {other:?}"),
    }
}

fn expect_float(actual: f64, expected: &Json) -> bool {
    if let Some(expected) = expected.as_f64() {
        return (actual - expected).abs() <= 1e-12 * (1.0 + expected.abs());
    }
    match expected.as_str() {
        Some("NaN") => actual.is_nan(),
        Some("Infinity") => actual.is_infinite() && actual.is_sign_positive(),
        Some("-Infinity") => actual.is_infinite() && actual.is_sign_negative(),
        _ => false,
    }
}

fn matches(actual: &Value, expected: &Expected) -> bool {
    match (actual, expected.kind.as_str()) {
        (Value::Null, "null") => expected.value.is_null(),
        (Value::Bool(value), "bool") => expected.value.as_bool() == Some(*value),
        (Value::Int(value), "int") => expected.value.as_i64() == Some(i64::from(*value)),
        (Value::Long(value), "long") | (Value::Duration(value), "duration") => {
            expected.value.as_i64() == Some(*value)
        }
        (Value::Unsigned(value), "unsigned") => expected.value.as_u64() == Some(*value),
        (Value::Float(value), "float") => expect_float(*value, &expected.value),
        (Value::Text(value), "text") => expected.value.as_str() == Some(value),
        (Value::DateTime(value), "date_time") => {
            expected.value.as_str().and_then(|value| value.parse().ok()) == Some(*value)
        }
        (Value::List(values), "list") => expected.value.as_array().is_some_and(|expected| {
            values.len() == expected.len()
                && values.iter().zip(expected).all(|(value, expected)| {
                    let expected: Expected =
                        serde_json::from_value(expected.clone()).expect("typed list fixture item");
                    matches(value, &expected)
                })
        }),
        _ => false,
    }
}

#[test]
fn expressions_match_recorded_ncalc_and_nina_results() {
    let fixture: Fixture = serde_json::from_str(include_str!("fixtures/ncalc-v7.json")).unwrap();
    assert_eq!(fixture.oracle.ncalc, "7.0.0.0");
    assert!(fixture.cases.len() >= 200, "M8 expression corpus");
    let zone = match fixture.oracle.time_zone.as_str() {
        "W. Europe Standard Time" | "Europe/Berlin" => "Europe/Berlin",
        "UTC" | "Etc/UTC" => "UTC",
        zone => zone,
    };
    let time_zone = TimeZone::get(zone).unwrap();
    let case_names: BTreeSet<_> = fixture.cases.iter().map(|case| case.id.as_str()).collect();
    assert_eq!(
        case_names.len(),
        fixture.cases.len(),
        "duplicate fixture id"
    );
    assert_eq!(functions().count(), 54);
    for function in functions() {
        assert!(
            case_names.contains(function.name),
            "uncovered: {}",
            function.name
        );
    }
    let mut failures = Vec::new();
    for case in fixture.cases {
        let context = FixtureContext {
            symbols: case
                .symbols
                .into_iter()
                .map(|(key, value)| (key, input(value)))
                .collect(),
            time_zone: time_zone.clone(),
        };
        let actual =
            Expression::parse(&case.expression).map(|expression| expression.evaluate(&context));
        let matched = match &actual {
            Err(_) => case.expected.kind == "parse_error",
            Ok(Err(_)) => case.expected.kind == "eval_error",
            Ok(Ok(actual)) => matches(actual, &case.expected),
        };
        if !matched {
            failures.push(format!(
                "{} ({:?}): expected {:?}, got {actual:?}",
                case.id, case.expression, case.expected
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn custom_callbacks_keep_arguments_lazy_and_list_static_symbols() {
    struct Select;
    impl Context for Select {
        fn symbol(&self, name: &str) -> Option<Value> {
            (name == "session.exposure").then_some(Value::Float(90.0))
        }
        fn function(
            &self,
            name: &str,
            args: &mut Arguments<'_>,
        ) -> Result<Option<Value>, EvalError> {
            if name == "session.First" {
                return args.evaluate(0).map(Some);
            }
            Ok(None)
        }
    }
    let source = "session.First(session.exposure, [omitted symbol], no_device())";
    let expression = Expression::parse(source).unwrap();
    assert_eq!(expression.source(), source);
    assert_eq!(
        expression.symbols().collect::<Vec<_>>(),
        ["omitted symbol", "session.exposure"]
    );
    assert_eq!(expression.evaluate(&Select).unwrap(), Value::Float(90.0));
}

#[test]
fn parser_and_evaluator_bound_work() {
    struct OversizedSymbol;
    impl Context for OversizedSymbol {
        fn symbol(&self, _name: &str) -> Option<Value> {
            Some(Value::Text("x".repeat(300_000)))
        }
    }

    assert!(Expression::parse(&" ".repeat(MAX_SOURCE_BYTES + 1)).is_err());
    assert!(Expression::parse(&format!("{}0{}", "(".repeat(150), ")".repeat(150))).is_err());
    let parsed = Expression::parse(&format!("1{}", "+1".repeat(150))).unwrap();
    assert_eq!(parsed.evaluate(&()), Err(EvalError::Limit));

    let parsed = Expression::parse("ToUpper(unbounded)").unwrap();
    assert_eq!(parsed.evaluate(&OversizedSymbol), Err(EvalError::Limit));
}
