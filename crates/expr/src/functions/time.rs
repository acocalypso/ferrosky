// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016–2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Sequencer/Logic/SymbolFunctions/TimeFunctions.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Core/Utility/CoreUtil.cs

use super::{Definition, define};
use crate::{Arguments, Context, EvalError, MAX_TEXT_BYTES, Value};
use jiff::{SignedDuration, Timestamp, civil::DateTime, tz::Offset};

macro_rules! component {
    ($name:literal, $method:ident) => {
        define($name, "Time", 0, Some(1), false, |ctx, a| {
            Ok(Value::Int(i32::from(calendar(ctx, a)?.local.$method())))
        })
    };
}

pub(super) const ALL: &[Definition] = &[
    define("Now", "Time", 0, Some(0), true, |ctx, _| {
        Ok(Value::Long(ctx.now().as_second()))
    }),
    component!("Hour", hour),
    component!("Minute", minute),
    component!("Day", day),
    component!("Month", month),
    component!("Year", year),
    define("Dow", "Time", 0, Some(1), false, |ctx, a| {
        let day = calendar(ctx, a)?.local.weekday().to_sunday_zero_offset();
        Ok(Value::Int(i32::from(day)))
    }),
    define("AddMinutes", "Time", 1, Some(2), true, |ctx, a| {
        add_time(ctx, a, 60.0)
    }),
    define("AddHours", "Time", 1, Some(2), true, |ctx, a| {
        add_time(ctx, a, 3600.0)
    }),
    define("SecondsSince", "Time", 1, Some(1), true, |ctx, a| {
        let start = calendar(ctx, a)?.local;
        let current = ctx.now().to_zoned_datetime(ctx.time_zone()).datetime();
        Ok(Value::Float(current.duration_since(start).as_secs_f64()))
    }),
    define("DateString", "Time", 2, Some(2), false, |ctx, a| {
        let date = calendar(ctx, a)?;
        let format = a.evaluate(1)?.text()?;
        date_string(&date, &format).map(Value::Text)
    }),
];

#[derive(Clone, Copy)]
struct Calendar {
    local: DateTime,
    offset: Option<Offset>,
}

fn timestamp(value: f64) -> Result<Timestamp, EvalError> {
    SignedDuration::try_from_secs_f64(value)
        .and_then(Timestamp::from_duration)
        .map_err(|_| EvalError::Range("timestamp"))
}

fn calendar(context: &dyn Context, args: &mut Arguments<'_>) -> Result<Calendar, EvalError> {
    let instant = if args.is_empty() {
        Ok(context.now())
    } else {
        args.evaluate(0).and_then(|v| timestamp(v.to_number()?))
    };
    if instant == Err(EvalError::Limit) {
        return Err(EvalError::Limit);
    }
    if let Ok(instant) = instant {
        let zoned = instant.to_zoned_datetime(context.time_zone());
        if zoned.year() >= 1 {
            return Ok(Calendar {
                local: zoned.datetime(),
                offset: Some(zoned.offset()),
            });
        }
    }
    Ok(Calendar {
        local: jiff::civil::date(1, 1, 1).at(0, 0, 0, 0),
        offset: None,
    })
}

fn add_time(
    context: &dyn Context,
    args: &mut Arguments<'_>,
    scale: f64,
) -> Result<Value, EvalError> {
    let (base, index) = if args.len() == 1 {
        (context.now(), 0)
    } else {
        (timestamp(args.evaluate(0)?.to_number()?)?, 1)
    };
    let seconds = args.evaluate(index)?.to_number()? * scale;
    let delta =
        SignedDuration::try_from_secs_f64(seconds).map_err(|_| EvalError::Range("time offset"))?;
    let zone = context.time_zone();
    let base = base.to_zoned_datetime(zone.clone());
    let date = base
        .datetime()
        .checked_add(delta)
        .map_err(|_| EvalError::Range("date"))?;
    if date.year() < 1 {
        return Err(EvalError::Range("date"));
    }
    let zoned = zone
        .to_ambiguous_zoned_datetime(date)
        .later()
        .map_err(|_| EvalError::Range("date"))?;
    let shifted = zoned.timestamp();
    let whole = shifted.as_second() - i64::from(shifted.subsec_nanosecond() < 0);
    Ok(Value::Float(whole as f64))
}

fn date_string(date: &Calendar, format: &str) -> Result<String, EvalError> {
    let mut date = *date;
    let pattern = match format {
        "d" => "MM/dd/yyyy",
        "D" => "dddd, dd MMMM yyyy",
        "f" => "dddd, dd MMMM yyyy HH:mm",
        "F" => "dddd, dd MMMM yyyy HH:mm:ss",
        "g" => "MM/dd/yyyy HH:mm",
        "G" | "" => "MM/dd/yyyy HH:mm:ss",
        "m" | "M" => "MMMM dd",
        "o" | "O" => "yyyy-MM-dd'T'HH:mm:ss.fffffffK",
        "r" | "R" => "ddd, dd MMM yyyy HH:mm:ss 'GMT'",
        "s" => "yyyy-MM-dd'T'HH:mm:ss",
        "t" => "HH:mm",
        "T" => "HH:mm:ss",
        "u" => "yyyy-MM-dd HH:mm:ss'Z'",
        "U" => {
            if let Some(offset) = date.offset {
                let instant = offset
                    .to_timestamp(date.local)
                    .map_err(|_| EvalError::Range("date"))?;
                date.local = instant
                    .to_zoned_datetime(jiff::tz::TimeZone::UTC)
                    .datetime();
            }
            "dddd, dd MMMM yyyy HH:mm:ss"
        }
        "y" | "Y" => "yyyy MMMM",
        other if other.chars().count() == 1 => return Err(EvalError::Type("a date format")),
        other => other,
    };
    custom_format(&date, pattern)
}

fn custom_format(date: &Calendar, pattern: &str) -> Result<String, EvalError> {
    let mut tokens = pattern.chars().peekable();
    let mut formatted = String::new();
    while let Some(token) = tokens.next() {
        match token {
            '\\' => formatted.push(tokens.next().ok_or(EvalError::Type("a date escape"))?),
            '\'' | '"' => loop {
                let ch = tokens
                    .next()
                    .ok_or(EvalError::Type("a quoted date literal"))?;
                if ch == token {
                    break;
                }
                formatted.push(if ch == '\\' {
                    tokens.next().ok_or(EvalError::Type("a date escape"))?
                } else {
                    ch
                });
            },
            '%' => {
                let next = tokens
                    .next()
                    .filter(|ch| *ch != '%')
                    .ok_or(EvalError::Type("a date format specifier"))?;
                formatted.push_str(&format_component(date, next, 1)?);
            }
            token => {
                let count = 1 + std::iter::from_fn(|| tokens.next_if_eq(&token)).count();
                formatted.push_str(&format_component(date, token, count)?);
            }
        }
        if formatted.len() > MAX_TEXT_BYTES {
            return Err(EvalError::Limit);
        }
    }
    Ok(formatted)
}

fn format_component(date: &Calendar, token: char, count: usize) -> Result<String, EvalError> {
    let local = date.local;
    let padded = |number: i32, width| format!("{number:0width$}");
    let short_hour = || {
        let hour = i32::from(local.hour()) % 12;
        if hour == 0 { 12 } else { hour }
    };
    Ok(match (token, count) {
        ('d', 1 | 2) => padded(i32::from(local.day()), count),
        ('d', 3) => local.strftime("%a").to_string(),
        ('d', _) => local.strftime("%A").to_string(),
        ('M', 1 | 2) => padded(i32::from(local.month()), count),
        ('M', 3) => local.strftime("%b").to_string(),
        ('M', _) => local.strftime("%B").to_string(),
        ('y', 1 | 2) => padded(i32::from(local.year()) % 100, count),
        ('y', _) => padded(i32::from(local.year()), count),
        ('H', _) => padded(i32::from(local.hour()), count.min(2)),
        ('h', _) => padded(short_hour(), count.min(2)),
        ('m', _) => padded(i32::from(local.minute()), count.min(2)),
        ('s', _) => padded(i32::from(local.second()), count.min(2)),
        ('t', _) => {
            let am = local.hour() < 12;
            match (am, count) {
                (true, 1) => "A",
                (true, _) => "AM",
                (false, 1) => "P",
                (false, _) => "PM",
            }
            .to_owned()
        }
        ('f' | 'F', 1..=7) => {
            let ticks = format!("{:07}", local.subsec_nanosecond() / 100);
            if token == 'F' {
                ticks[..count].trim_end_matches('0').to_owned()
            } else {
                ticks[..count].to_owned()
            }
        }
        ('f' | 'F', _) => return Err(EvalError::Range("date fraction")),
        ('z', _) => offset_text(date.offset.unwrap_or(Offset::UTC), count),
        ('K', _) => date
            .offset
            .map_or_else(String::new, |offset| offset_text(offset, 3)),
        ('g', _) => "A.D.".to_owned(),
        (literal, _) => literal.to_string().repeat(count),
    })
}

fn offset_text(offset: Offset, count: usize) -> String {
    let seconds = offset.seconds();
    let magnitude = seconds.abs();
    let sign = if seconds < 0 { '-' } else { '+' };
    let hours = magnitude / 3600;
    let minutes = magnitude / 60 % 60;
    match count {
        1 => format!("{sign}{hours}"),
        2 => format!("{sign}{hours:02}"),
        _ => format!("{sign}{hours:02}:{minutes:02}"),
    }
}
