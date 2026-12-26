// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Core/Model/CustomHorizon.cs

//! Horizon files: azimuth and altitude pairs as text, or `MountWizzard4` points (`.hpts`).

use std::collections::BTreeMap;

use ferrosky_profile::HorizonPoint;

use super::{FileError, ImportKind, ImportLine, Parsed, Payload};

const MAX_POINTS: usize = 3600;

/// Points by azimuth, in millionths of a degree so that they can be ordered.
type Map = BTreeMap<i64, f64>;

#[allow(clippy::cast_possible_truncation)] // Azimuths are checked to be within a circle.
fn key(azimuth: f64) -> i64 {
    (azimuth * 1e6).round() as i64
}

const FULL: i64 = 360_000_000;

fn insert(map: &mut Map, azimuth: f64, altitude: f64) -> Result<bool, FileError> {
    if !(0.0..=360.0).contains(&azimuth) || !(-90.0..=90.0).contains(&altitude) {
        return Ok(false);
    }
    map.insert(key(azimuth), altitude);
    if map.len() > MAX_POINTS {
        return Err(FileError::Unreadable("too many horizon points".into()));
    }
    Ok(true)
}

/// Lines of `azimuth altitude`; `#` starts a comment.
pub(super) fn read(text: &str) -> Result<Parsed, FileError> {
    let mut map = Map::new();
    let mut invalid = 0_usize;
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let columns: Vec<&str> = line
            .split(['\t', ' ', ',', ';'])
            .filter(|c| !c.is_empty())
            .collect();
        let pair = match columns.as_slice() {
            [azimuth, altitude] => azimuth.parse().ok().zip(altitude.parse().ok()),
            _ => None,
        };
        let taken = match pair {
            Some((azimuth, altitude)) => insert(&mut map, azimuth, altitude)?,
            None => false,
        };
        invalid += usize::from(!taken);
    }
    finish(map, invalid)
}

/// A JSON array of `[altitude, azimuth]` pairs.
pub(super) fn read_hpts(text: &str) -> Result<Parsed, FileError> {
    let points: Vec<[f64; 2]> =
        serde_json::from_str(text).map_err(|e| FileError::Unreadable(e.to_string()))?;
    let mut map = Map::new();
    for [altitude, azimuth] in points {
        if altitude < 0.0 || !insert(&mut map, azimuth, altitude)? {
            return Err(FileError::Unreadable(
                "a horizon point is out of range".into(),
            ));
        }
    }
    finish(map, 0)
}

fn finish(mut map: Map, invalid: usize) -> Result<Parsed, FileError> {
    if map.len() < 2 {
        return Err(FileError::UnknownFormat);
    }
    // Close the circle the way N.I.N.A. does: north gets the nearest point.
    if !map.contains_key(&0) {
        let north = map.get(&FULL).copied().or_else(|| {
            let (&low, &first) = map.first_key_value()?;
            let (&high, &last) = map.last_key_value()?;
            Some(if FULL - high < low { last } else { first })
        });
        map.extend(north.map(|altitude| (0, altitude)));
    }
    // Ferrosky wraps at north by itself; only a different value at 360 carries information.
    let north = map.get(&0).copied();
    if let Some(end) = map.remove(&FULL)
        && north != Some(end)
    {
        map.insert(FULL - 1000, end);
    }
    #[allow(clippy::cast_precision_loss)]
    let horizon: Vec<HorizonPoint> = map
        .into_iter()
        .map(|(azimuth, altitude_deg)| HorizonPoint {
            azimuth_deg: azimuth as f64 / 1e6,
            altitude_deg,
        })
        .collect();
    let range = horizon.iter().fold((f64::MAX, f64::MIN), |(low, high), p| {
        (low.min(p.altitude_deg), high.max(p.altitude_deg))
    });
    let mut lines = vec![
        ImportLine::take("horizonPoints", horizon.len()),
        ImportLine::take("horizonRange", format!("{} to {}", range.0, range.1)),
    ];
    if invalid > 0 {
        lines.push(ImportLine::skip("horizonLines", invalid, "invalid"));
    }
    Ok(Parsed {
        kind: ImportKind::Horizon,
        lines,
        payload: Payload::Horizon(horizon),
    })
}
