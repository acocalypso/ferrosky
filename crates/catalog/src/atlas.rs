// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Lift Celestia Atlas's normalized catalogue records into the common object representation.

use std::collections::HashSet;
use std::io;

use serde_json::{Map, Value};

use crate::{CatalogObject, PackManifest, normalize_identifier};

pub(super) fn records(mut document: Value) -> io::Result<(Value, Vec<CatalogObject>)> {
    if let Value::Array(list) = document {
        return Ok((
            Value::Null,
            list.into_iter()
                .filter_map(|row| object(row, "Object"))
                .collect(),
        ));
    }
    let root = document.as_object_mut().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "expected a normalized catalogue object or array",
        )
    })?;
    let metadata = root.remove("meta").unwrap_or_default();
    let items = if let Some(list) = take_list(root, "objects") {
        list.into_iter()
            .filter_map(|row| object(row, "Object"))
            .collect()
    } else if let Some(mut stars) = take_list(root, "stars") {
        stars.extend(take_list(root, "searchStars").unwrap_or_default());
        stars
            .into_iter()
            .filter_map(|row| object(row, "Star"))
            .collect()
    } else if let Some(rows) = take_list(root, "rows") {
        let columns = take_list(root, "columns").ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "catalogue rows must declare columns",
            )
        })?;
        rows.into_iter()
            .filter_map(|row| variable_star(row, &columns))
            .collect()
    } else if let Some(rows) = take_list(root, "crossIds") {
        rows.into_iter().filter_map(cross_id).collect()
    } else if let Some(rows) = take_list(root, "constellations") {
        let vertices = root.remove("vertices").unwrap_or_default();
        rows.into_iter()
            .filter_map(|row| constellation(row, &vertices))
            .collect()
    } else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unsupported Atlas catalogue collection",
        ));
    };
    Ok((metadata, items))
}

pub(super) fn merge_metadata(manifest: &mut PackManifest, meta: &Value) {
    let source_name = text(meta, &["name", "catalogue", "source"]);
    if manifest.name.trim().is_empty() {
        manifest.name = source_name.unwrap_or(&manifest.id).to_owned();
    }
    if manifest.source.trim().is_empty() {
        manifest.source = text(meta, &["sourceUrl", "project", "source", "catalogue"])
            .unwrap_or(&manifest.name)
            .to_owned();
    }
    if manifest.attribution.trim().is_empty() {
        manifest.attribution = text(meta, &["attribution"])
            .unwrap_or(&manifest.source)
            .to_owned();
    }
    if manifest.license.is_none() {
        manifest.license = text(meta, &["license"]).map(str::to_owned);
    }
    if manifest.license_url.is_none() {
        manifest.license_url = text(meta, &["licenseUrl"]).map(str::to_owned);
    }
    if manifest.version.is_none() {
        manifest.version = text(meta, &["version", "sourceDate", "retrievedAt"]).map(str::to_owned);
    }
    if manifest.modifications.is_none() {
        manifest.modifications = text(meta, &["modifications"]).map(str::to_owned);
    }
}

fn take_list(root: &mut Map<String, Value>, key: &str) -> Option<Vec<Value>> {
    match root.remove(key) {
        Some(Value::Array(list)) => Some(list),
        _ => None,
    }
}

fn text<'a>(record: &'a Value, names: &[&str]) -> Option<&'a str> {
    names.iter().find_map(|name| {
        record
            .get(name)?
            .as_str()
            .map(str::trim)
            .filter(|text| !text.is_empty())
    })
}

fn number(record: &Value, names: &[&str]) -> Option<f64> {
    names
        .iter()
        .find_map(|name| record.get(name)?.as_f64().filter(|value| value.is_finite()))
}

fn object(record: Value, fallback: &str) -> Option<CatalogObject> {
    let id = text(&record, &["id", "primaryName", "catalogId", "uid", "name"])?.to_owned();
    let name = text(&record, &["commonName", "name", "primaryName", "id"])
        .unwrap_or(&id)
        .to_owned();
    let mut aliases = Vec::new();
    let mut seen = HashSet::from([normalize_identifier(&id), normalize_identifier(&name)]);
    let mut push = |alias: String| {
        let key = normalize_identifier(&alias);
        if !key.is_empty() && seen.insert(key) {
            aliases.push(alias);
        }
    };
    for key in ["aliases", "crossIdentifiers"] {
        if let Some(values) = record.get(key).and_then(Value::as_array) {
            for alias in values.iter().filter_map(Value::as_str) {
                push(alias.to_owned());
            }
        }
    }
    for key in [
        "primaryName",
        "catalogId",
        "uid",
        "alias",
        "packedDesignation",
    ] {
        if let Some(alias) = text(&record, &[key]) {
            push(alias.to_owned());
        }
    }
    for (key, label) in [("hd", "HD"), ("hip", "HIP"), ("sao", "SAO"), ("hyg", "HYG")] {
        if let Some(value) = record.get(key).and_then(Value::as_u64) {
            push(format!("{label} {value}"));
        }
    }
    for source in record
        .get("sources")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(alias) = text(source, &["identifier"]) {
            push(alias.to_owned());
        }
    }
    let coords = record.get("coordinates").unwrap_or(&Value::Null);
    let ra_deg = number(&record, &["raDeg"])
        .or_else(|| number(coords, &["raDeg"]))
        .or_else(|| number(&record, &["ra"]).map(|hours| hours * 15.0))
        .map(|ra| ra.rem_euclid(360.0));
    let dec_deg = number(&record, &["decDeg", "dec"])
        .or_else(|| number(coords, &["decDeg"]))
        .filter(|dec| (-90.0..=90.0).contains(dec));
    let shape = record.get("shape").unwrap_or(&Value::Null);
    let properties = record.get("properties").unwrap_or(&Value::Null);
    Some(CatalogObject {
        id,
        name,
        aliases,
        object_type: text(&record, &["type", "objectType", "typeCode"])
            .unwrap_or_else(|| {
                if record.get("perihelionTt").is_some() {
                    "Comet"
                } else {
                    fallback
                }
            })
            .to_owned(),
        ra_deg,
        dec_deg,
        magnitude: number(&record, &["mag", "magnitude", "maxMagnitude"]),
        size_arcmin: number(&record, &["majorArcmin", "major"])
            .or_else(|| number(shape, &["majorArcmin"]))
            .filter(|size| *size >= 0.0),
        constellation: text(&record, &["constellation", "con"])
            .or_else(|| text(properties, &["constellation"]))
            .map(str::to_owned),
        details: record,
    })
}

fn variable_star(row: Value, columns: &[Value]) -> Option<CatalogObject> {
    let Value::Array(row) = row else { return None };
    let mut details: Map<String, Value> = columns
        .iter()
        .filter_map(Value::as_str)
        .zip(row)
        .map(|(column, field)| (column.to_owned(), field))
        .collect();
    let number = details.get("gcvsNumber")?.as_str()?;
    details.insert("id".into(), format!("GCVS {number}").into());
    object(Value::Object(details), "Variable star")
}

fn cross_id(mut entry: Value) -> Option<CatalogObject> {
    let hd = text(&entry, &["hdDesignation"])?.to_owned();
    let aliases: Vec<_> = entry
        .get("saos")?
        .as_array()?
        .iter()
        .filter_map(Value::as_u64)
        .map(|sao| Value::String(format!("SAO {sao}")))
        .collect();
    let record = entry.as_object_mut()?;
    record.insert("id".into(), hd.into());
    record.insert("aliases".into(), aliases.into());
    object(entry, "Star cross-identification")
}

fn constellation(mut entry: Value, vertices: &Value) -> Option<CatalogObject> {
    let id = text(&entry, &["iau"])?.to_owned();
    let used = entry
        .get("lines")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_array)
        .flatten()
        .filter_map(Value::as_u64);
    let points: Map<String, Value> = used
        .filter_map(|hip| {
            let key = hip.to_string();
            let point = vertices.get(&key)?.clone();
            Some((key, point))
        })
        .collect();
    let record = entry.as_object_mut()?;
    record.insert("id".into(), id.into());
    record.insert("vertices".into(), points.into());
    object(entry, "Constellation")
}
