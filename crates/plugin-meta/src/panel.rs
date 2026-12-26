// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Panels a plugin shows in the clients, described as data (`[[extensions.panels]]`).
//!
//! A plugin never draws: it names items (text, value, form, button, chart, image, table), and
//! every client renders them in its own style. Items read from the plugin's routes or events and
//! write to its routes only.
//!
//! ```toml
//! [[extensions.panels]]
//! id = "stars"
//! title = "Star counter"
//! placement = "imagingSide"
//!
//! [[extensions.panels.items]]
//! type = "value"
//! label = "Stars"
//! source = { route = "/stars", pointer = "/count", everyS = 5 }
//! ```
//!
//! A client that does not know an item type shows a placeholder, so [`PanelItem::Unknown`] is not
//! an error. A known item with wrong fields is.

use crate::ManifestError;
use crate::manifest::invalid;
use crate::schema::check_schema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;

/// Most panels of one plugin.
pub const MAX_PANELS: usize = 8;
/// Most items of one panel.
pub const MAX_ITEMS: usize = 50;
/// Longest text of an item in bytes.
pub const MAX_TEXT: usize = 2000;
/// Most lines of one chart and columns of one table.
pub const MAX_COLUMNS: usize = 8;
/// Seconds between two readings of a route when the panel names none.
pub const DEFAULT_EVERY_S: u32 = 5;
/// Values a chart keeps when the panel names no number.
pub const DEFAULT_POINTS: u32 = 120;

/// Where a panel appears.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub enum Placement {
    /// A page beside the devices.
    RigTab,
    /// A section beside the image.
    ImagingSide,
    /// A page of its own in the plugin area.
    ToolsPage,
}

/// What an item shows: a route of the plugin, read again and again, or one of its events.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Hash)]
#[serde(untagged, deny_unknown_fields)]
pub enum Source {
    /// The JSON answer of `GET /plugins/{id}/api<route>`.
    Route {
        /// Path below `/plugins/{id}/api`, starting with `/`.
        route: String,
        /// JSON pointer into the answer; empty for all of it.
        #[serde(default)]
        pointer: String,
        /// Seconds between two readings, 1 to 3600.
        #[serde(default = "default_every", rename = "everyS")]
        every_s: u32,
    },
    /// The payload of the event `plugin.<id>.<event>`.
    Event {
        /// Event name without the `plugin.<id>.` prefix.
        event: String,
        /// JSON pointer into the payload; empty for all of it.
        #[serde(default)]
        pointer: String,
    },
}

const fn default_every() -> u32 {
    DEFAULT_EVERY_S
}

impl Source {
    /// The JSON pointer.
    #[must_use]
    pub fn pointer(&self) -> &str {
        match self {
            Self::Route { pointer, .. } | Self::Event { pointer, .. } => pointer,
        }
    }
}

/// Method of a route that a form or button calls.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "UPPERCASE")]
pub enum Method {
    /// `POST`.
    #[default]
    Post,
    /// `PUT`.
    Put,
    /// `DELETE`.
    Delete,
}

impl Method {
    /// Wire name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Delete => "DELETE",
        }
    }
}

/// One line of a chart.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Series {
    /// Name in the legend.
    pub label: String,
    /// A number, which is added to the line, or a list of numbers or `[x, y]` pairs, which
    /// replaces it.
    pub source: Source,
}

/// One column of a table.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Column {
    /// Heading.
    pub title: String,
    /// JSON pointer into a row; empty for the row itself.
    #[serde(default)]
    pub pointer: String,
}

/// An item a client can draw.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum KnownItem {
    /// A paragraph.
    Text {
        /// The text, shown as it is.
        text: String,
    },
    /// A labelled reading.
    Value {
        /// Label.
        label: String,
        /// Where the value comes from.
        source: Source,
        /// Unit behind the value.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unit: Option<String>,
        /// Decimals of a number, 0 to 6; as sent when absent.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        decimals: Option<u8>,
    },
    /// Fields sent to a route as one JSON object.
    Form {
        /// Heading.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        /// Object schema of the fields in the [subset](crate::schema), without secrets.
        schema: Value,
        /// Path below `/plugins/{id}/api`.
        route: String,
        /// Method of the call.
        #[serde(default)]
        method: Method,
        /// Text of the button.
        submit: String,
    },
    /// A button that calls a route.
    Button {
        /// Text of the button.
        label: String,
        /// Path below `/plugins/{id}/api`.
        route: String,
        /// Method of the call.
        #[serde(default)]
        method: Method,
        /// JSON body.
        #[serde(default, skip_serializing_if = "Value::is_null")]
        body: Value,
        /// Question to answer before the call.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        confirm: Option<String>,
    },
    /// Lines over time or over x.
    Chart {
        /// Heading.
        title: String,
        /// The lines.
        series: Vec<Series>,
        /// Unit of the y axis.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unit: Option<String>,
        /// Values kept per line, 2 to 2000.
        #[serde(default = "default_points")]
        points: u32,
    },
    /// A JPEG or PNG picture of a route.
    Image {
        /// What the picture shows, for people who cannot see it.
        label: String,
        /// Path below `/plugins/{id}/api`.
        route: String,
        /// Seconds between two readings, 1 to 3600; once when absent.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        every_s: Option<u32>,
    },
    /// Rows of a list.
    Table {
        /// Heading.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        /// A list; every entry is a row.
        source: Source,
        /// The columns.
        columns: Vec<Column>,
    },
}

const fn default_points() -> u32 {
    DEFAULT_POINTS
}

/// The `type` of every [`KnownItem`].
pub const ITEM_TYPES: [&str; 7] = ["text", "value", "form", "button", "chart", "image", "table"];

/// An item of a panel.
#[derive(Clone, Debug, PartialEq)]
pub enum PanelItem {
    /// An item this version can draw.
    Known(KnownItem),
    /// An item of a newer Ferrosky, by its `type`. Clients show a placeholder.
    Unknown(String),
}

/// A panel of a plugin.
#[derive(Clone, Debug, PartialEq)]
pub struct PluginPanel {
    /// Id, unique within the plugin.
    pub id: String,
    /// Title.
    pub title: String,
    /// Where it appears.
    pub placement: Placement,
    /// Its items from top to bottom.
    pub items: Vec<PanelItem>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawPanel {
    id: String,
    title: String,
    placement: Placement,
    items: Vec<Value>,
}

impl PluginPanel {
    /// Reads and checks a panel. `field` names it in the error.
    ///
    /// # Errors
    /// The first field that breaks a rule.
    pub fn parse(field: &str, value: &Value) -> Result<Self, ManifestError> {
        let raw = RawPanel::deserialize(value).map_err(|e| invalid(field, e.to_string()))?;
        let id_ok = !raw.id.is_empty()
            && raw.id.len() <= 64
            && raw.id.bytes().all(|b| {
                b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
            });
        if !id_ok {
            return Err(invalid(
                format!("{field}.id"),
                "must be 1 to 64 characters of [a-z0-9._-]",
            ));
        }
        label(&format!("{field}.title"), &raw.title)?;
        if raw.items.is_empty() || raw.items.len() > MAX_ITEMS {
            return Err(invalid(
                format!("{field}.items"),
                format!("needs 1 to {MAX_ITEMS} items"),
            ));
        }
        let items = raw
            .items
            .iter()
            .enumerate()
            .map(|(i, item)| PanelItem::parse(&format!("{field}.items[{i}]"), item))
            .collect::<Result<_, _>>()?;
        Ok(Self {
            id: raw.id,
            title: raw.title,
            placement: raw.placement,
            items,
        })
    }
}

/// Reads and checks every panel of a plugin.
///
/// # Errors
/// The first field that breaks a rule.
pub fn parse_panels(field: &str, panels: &[Value]) -> Result<Vec<PluginPanel>, ManifestError> {
    if panels.len() > MAX_PANELS {
        return Err(invalid(
            field,
            format!("allows at most {MAX_PANELS} panels"),
        ));
    }
    let mut ids = BTreeSet::new();
    let mut parsed = Vec::with_capacity(panels.len());
    for (i, value) in panels.iter().enumerate() {
        let field = format!("{field}[{i}]");
        let panel = PluginPanel::parse(&field, value)?;
        if !ids.insert(panel.id.clone()) {
            return Err(invalid(
                format!("{field}.id"),
                format!("duplicate id `{}`", panel.id),
            ));
        }
        parsed.push(panel);
    }
    Ok(parsed)
}

impl PanelItem {
    /// Reads and checks an item.
    ///
    /// # Errors
    /// A known item with wrong fields, or an item without a `type`.
    pub fn parse(field: &str, value: &Value) -> Result<Self, ManifestError> {
        let Some(kind) = value.get("type").and_then(Value::as_str) else {
            return Err(invalid(field, "needs a `type`"));
        };
        if !ITEM_TYPES.contains(&kind) {
            return Ok(Self::Unknown(kind.to_owned()));
        }
        let item = KnownItem::deserialize(value).map_err(|e| invalid(field, e.to_string()))?;
        item.check(field)?;
        Ok(Self::Known(item))
    }
}

impl KnownItem {
    fn check(&self, field: &str) -> Result<(), ManifestError> {
        let at = |name: &str| format!("{field}.{name}");
        match self {
            Self::Text { text } => {
                if text.trim().is_empty() || text.len() > MAX_TEXT {
                    return Err(invalid(at("text"), format!("needs 1 to {MAX_TEXT} bytes")));
                }
            }
            Self::Value {
                label: name,
                source,
                decimals,
                ..
            } => {
                label(&at("label"), name)?;
                check_source(&at("source"), source)?;
                if decimals.is_some_and(|d| d > 6) {
                    return Err(invalid(at("decimals"), "must be 0 to 6"));
                }
            }
            Self::Form {
                schema,
                route,
                submit,
                ..
            } => {
                let fields = schema.get("properties").and_then(Value::as_object);
                if schema.get("type").and_then(Value::as_str) != Some("object")
                    || fields.is_none_or(serde_json::Map::is_empty)
                {
                    return Err(invalid(
                        at("schema"),
                        "must be an object schema with at least one property",
                    ));
                }
                check_schema(&at("schema"), schema, false)?;
                check_route(&at("route"), route)?;
                label(&at("submit"), submit)?;
            }
            Self::Button {
                label: name,
                route,
                confirm,
                ..
            } => {
                label(&at("label"), name)?;
                check_route(&at("route"), route)?;
                if confirm
                    .as_ref()
                    .is_some_and(|c| c.trim().is_empty() || c.len() > MAX_TEXT)
                {
                    return Err(invalid(
                        at("confirm"),
                        format!("needs 1 to {MAX_TEXT} bytes"),
                    ));
                }
            }
            Self::Chart {
                title,
                series,
                points,
                ..
            } => {
                label(&at("title"), title)?;
                count(&at("series"), series.len())?;
                for (i, line) in series.iter().enumerate() {
                    label(&at(&format!("series[{i}].label")), &line.label)?;
                    check_source(&at(&format!("series[{i}].source")), &line.source)?;
                }
                if !(2..=2000).contains(points) {
                    return Err(invalid(at("points"), "must be 2 to 2000"));
                }
            }
            Self::Image {
                label: name,
                route,
                every_s,
            } => {
                label(&at("label"), name)?;
                check_route(&at("route"), route)?;
                if let Some(every) = every_s {
                    check_every(&at("everyS"), *every)?;
                }
            }
            Self::Table {
                source, columns, ..
            } => {
                check_source(&at("source"), source)?;
                count(&at("columns"), columns.len())?;
                for (i, column) in columns.iter().enumerate() {
                    label(&at(&format!("columns[{i}].title")), &column.title)?;
                    check_pointer(&at(&format!("columns[{i}].pointer")), &column.pointer)?;
                }
            }
        }
        Ok(())
    }
}

fn label(field: &str, text: &str) -> Result<(), ManifestError> {
    if text.trim().is_empty() || text.chars().count() > 80 {
        return Err(invalid(field, "must be 1 to 80 characters"));
    }
    Ok(())
}

fn count(field: &str, len: usize) -> Result<(), ManifestError> {
    if len == 0 || len > MAX_COLUMNS {
        return Err(invalid(field, format!("needs 1 to {MAX_COLUMNS} entries")));
    }
    Ok(())
}

fn check_every(field: &str, every: u32) -> Result<(), ManifestError> {
    if !(1..=3600).contains(&every) {
        return Err(invalid(field, "must be 1 to 3600 seconds"));
    }
    Ok(())
}

fn check_source(field: &str, source: &Source) -> Result<(), ManifestError> {
    check_pointer(&format!("{field}.pointer"), source.pointer())?;
    match source {
        Source::Route { route, every_s, .. } => {
            check_route(&format!("{field}.route"), route)?;
            check_every(&format!("{field}.everyS"), *every_s)
        }
        Source::Event { event, .. } => {
            let ok = (1..=64).contains(&event.len())
                && event
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'));
            if ok {
                Ok(())
            } else {
                Err(invalid(
                    format!("{field}.event"),
                    "must be 1 to 64 characters of [A-Za-z0-9_.-]",
                ))
            }
        }
    }
}

fn check_pointer(field: &str, pointer: &str) -> Result<(), ManifestError> {
    if (pointer.is_empty() || pointer.starts_with('/')) && pointer.len() <= 200 {
        Ok(())
    } else {
        Err(invalid(field, "must be a JSON pointer such as `/count`"))
    }
}

/// The path must stay below the routes of the plugin, whatever a client does with it.
fn check_route(field: &str, route: &str) -> Result<(), ManifestError> {
    let path = route.split('?').next().unwrap_or_default();
    let segments = path
        .strip_prefix('/')
        .is_some_and(|rest| rest.split('/').all(|part| !matches!(part, "" | "." | "..")));
    let plain = route
        .bytes()
        .all(|b| b.is_ascii_graphic() && !matches!(b, b'\\' | b'#' | b'%' | b'"'));
    if segments && plain && route.len() <= 200 {
        Ok(())
    } else {
        Err(invalid(
            field,
            "must be a path such as `/stars` without empty or dot segments, `%`, `#` or `\\`",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn panel(items: &Value) -> Value {
        json!({"id": "stars", "title": "Stars", "placement": "imagingSide", "items": items})
    }

    fn field_of(value: &Value) -> String {
        match PluginPanel::parse("p", value) {
            Err(ManifestError::Invalid { field, .. }) => field,
            other => panic!("expected an invalid field, got {other:?}"),
        }
    }

    #[test]
    fn every_item_type_is_read() {
        let panel = PluginPanel::parse(
            "p",
            &panel(&json!([
                {"type": "text", "text": "Counts stars."},
                {"type": "value", "label": "Stars", "unit": "px", "decimals": 1,
                 "source": {"route": "/stars", "pointer": "/count"}},
                {"type": "form", "route": "/limit", "method": "PUT", "submit": "Save",
                 "schema": {"type": "object", "properties": {"limit": {"type": "integer"}}}},
                {"type": "button", "label": "Reset", "route": "/reset", "confirm": "Reset?"},
                {"type": "chart", "title": "Stars", "series":
                 [{"label": "Count", "source": {"event": "stars", "pointer": "/count"}}]},
                {"type": "image", "label": "Star map", "route": "/map.png?size=300", "everyS": 10},
                {"type": "table", "source": {"route": "/list", "everyS": 60},
                 "columns": [{"title": "Name", "pointer": "/name"}, {"title": "Row"}]},
                {"type": "hologram", "depth": 3},
            ])),
        )
        .expect("valid panel");
        assert_eq!(panel.placement, Placement::ImagingSide);
        assert_eq!(panel.items.len(), 8);
        assert_eq!(panel.items[7], PanelItem::Unknown("hologram".into()));
        let PanelItem::Known(KnownItem::Value { source, .. }) = &panel.items[1] else {
            panic!("{:?}", panel.items[1]);
        };
        assert_eq!(
            source,
            &Source::Route {
                route: "/stars".into(),
                pointer: "/count".into(),
                every_s: DEFAULT_EVERY_S,
            }
        );
        let known = panel
            .items
            .iter()
            .filter(|item| matches!(item, PanelItem::Known(_)))
            .count();
        assert_eq!(known, ITEM_TYPES.len());
    }

    #[test]
    fn wrong_fields_are_named() {
        let bad_route =
            |route: &str| panel(&json!([{"type": "button", "label": "Go", "route": route}]));
        for route in [
            "stars",
            "/",
            "/a//b",
            "/../x",
            "/a/./b",
            "/a\\b",
            "/%2e%2e/x",
            "/a b",
            "//host/x",
        ] {
            assert_eq!(field_of(&bad_route(route)), "p.items[0].route", "{route}");
        }
        for (item, field) in [
            (json!({"text": "x"}), "p.items[0]"),
            (json!({"type": "text"}), "p.items[0]"),
            (json!({"type": "text", "text": " "}), "p.items[0].text"),
            (
                json!({"type": "text", "text": "x", "colour": "red"}),
                "p.items[0]",
            ),
            (
                json!({"type": "value", "label": "x", "source": {"route": "/a", "everyS": 0}}),
                "p.items[0].source.everyS",
            ),
            (
                json!({"type": "value", "label": "x", "source": {"event": "a b"}}),
                "p.items[0].source.event",
            ),
            (
                json!({"type": "value", "label": "x", "source": {"route": "/a", "pointer": "b"}}),
                "p.items[0].source.pointer",
            ),
            (
                json!({"type": "chart", "title": "x", "series": []}),
                "p.items[0].series",
            ),
            (
                json!({"type": "form", "route": "/a", "submit": "Go", "schema": {"type": "object"}}),
                "p.items[0].schema",
            ),
            (
                json!({"type": "table", "source": {"route": "/a"}, "columns": []}),
                "p.items[0].columns",
            ),
        ] {
            assert_eq!(field_of(&panel(&json!([item]))), field, "{item}");
        }
        assert_eq!(field_of(&panel(&json!([]))), "p.items");
        assert_eq!(field_of(&json!(true)), "p");
    }

    #[test]
    fn panel_ids_are_unique() {
        let one = panel(&json!([{"type": "text", "text": "x"}]));
        assert!(parse_panels("panels", std::slice::from_ref(&one)).is_ok());
        assert!(matches!(
            parse_panels("panels", &[one.clone(), one.clone()]),
            Err(ManifestError::Invalid { field, .. }) if field == "panels[1].id"
        ));
        assert!(parse_panels("panels", &vec![one; MAX_PANELS + 1]).is_err());
    }
}
