// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Fetch sky data on the daemon connection, independent of the UI frame rate.
use super::{Kind, Object, Point, Target, View, j2000};
use ferrosky_atlas::landscape::{Horizon, HorizonPoint};
use ferrosky_client::{Client, ClientError};
use ferrosky_core::{coords::Site, units::Angle};
use ferrosky_proto::{
    AnyJson, Coordinates,
    catalog::CatalogQuery,
    framing::{Field, FieldRequest},
    solar_system::CometQuery,
};
use serde_json::Value;

/// The site and the horizon around it.
pub(in crate::app) type Observer = (Site, Vec<HorizonPoint>);

/// The site of the active profile.
pub(super) async fn observe(client: &Client) -> Option<Observer> {
    let profile = client.active_profile().await.ok()?;
    observer(&profile.settings.0)
}

#[derive(Default)]
pub(in crate::app) struct Sky {
    pub targets: Vec<Target>,
    pub objects: Vec<Object>,
    pub lines: Vec<[Point; 2]>,
    pub horizon: Option<Horizon>,
    pub site: Option<Observer>,
    pub field: Option<Field>,
}

pub(super) fn point(c: &Coordinates) -> Point {
    j2000(c.ra_deg, c.dec_deg)
}

fn moving(id: String, name: String, coordinates: Coordinates, magnitude: Option<f64>) -> Target {
    Target {
        id,
        name,
        coordinates: Some(coordinates),
        magnitude,
        aliases: Vec::new(),
        object_type: "Solar system".into(),
        size_arcmin: None,
        constellation: None,
        surface_brightness: None,
        details: AnyJson(Value::Null),
    }
}

fn observer(profile: &Value) -> Option<Observer> {
    let site = profile.get("site")?;
    let points = site["horizon"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            Some(HorizonPoint {
                azimuth_deg: row["azimuthDeg"].as_f64()?,
                altitude_deg: row["altitudeDeg"].as_f64()?,
            })
        })
        .collect();
    let site = Site {
        latitude: Angle::from_deg(site["latitudeDeg"].as_f64()?),
        longitude: Angle::from_deg(site["longitudeDeg"].as_f64()?),
        elevation_m: site["elevationM"].as_f64().unwrap_or_default(),
    };
    Some((site, points))
}

fn segments(row: &Value, lines: &mut Vec<[Point; 2]>) {
    let vertex = |key: &Value| {
        let p = &row["vertices"][key.as_u64()?.to_string()];
        Some(j2000(
            p[0].as_f64().or_else(|| p["raDeg"].as_f64())?,
            p[1].as_f64().or_else(|| p["decDeg"].as_f64())?,
        ))
    };
    for path in row["lines"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_array)
    {
        for pair in path.windows(2) {
            if let (Some(a), Some(b)) = (vertex(&pair[0]), vertex(&pair[1])) {
                lines.push([a, b]);
            }
        }
    }
}

impl Sky {
    pub async fn load(
        client: &Client,
        view: View,
        at: jiff::Timestamp,
    ) -> Result<Self, ClientError> {
        let aspect = f64::from(view.canvas[1]) / f64::from(view.canvas[0]);
        let radius = (view.fov * 0.55 * aspect.hypot(1.)).min(90.);
        let cone = CatalogQuery {
            ra_deg: Some(view.center.ra_deg),
            dec_deg: Some(view.center.dec_deg),
            radius_deg: Some(radius),
            limit: Some(500),
            ..CatalogQuery::default()
        };
        let mut sky = Self {
            targets: client.catalog_query(&cone).await?,
            ..Self::default()
        };
        let stars = CatalogQuery {
            object_type: Some("Star".into()),
            ..cone
        };
        if let Ok(entries) = client.catalog_query(&stars).await {
            let ids: std::collections::HashSet<_> =
                sky.targets.iter().map(|t| t.id.clone()).collect();
            sky.targets
                .extend(entries.into_iter().filter(|t| !ids.contains(&t.id)));
        }
        let lines = CatalogQuery {
            object_type: Some("Constellation".into()),
            limit: Some(100),
            ..CatalogQuery::default()
        };
        if let Ok(entries) = client.catalog_query(&lines).await {
            for entry in entries {
                segments(&entry.details.0, &mut sky.lines);
            }
        }
        if let Ok(data) = client.solar_system_bodies(Some(&at.to_string())).await {
            sky.targets.extend(
                data.bodies
                    .into_iter()
                    .map(|b| moving(b.id, b.name, b.coordinates, b.magnitude)),
            );
        }
        let query = CometQuery {
            at: Some(ferrosky_proto::Timestamp(at)),
            q: None,
            max_magnitude: Some(14.),
            limit: Some(100),
        };
        if let Ok(data) = client.solar_system_comets(&query).await {
            sky.targets.extend(data.comets.into_iter().map(|b| {
                moving(
                    b.id.clone(),
                    b.name.unwrap_or(b.id),
                    b.coordinates,
                    b.magnitude,
                )
            }));
        }
        sky.objects = sky
            .targets
            .iter()
            .enumerate()
            .filter_map(|(index, t)| {
                let kind = match t.object_type.as_str() {
                    "Star" | "Variable star" | "star" => Kind::Star,
                    "Solar system" => Kind::Solar,
                    _ => Kind::Deep,
                };
                Some(Object {
                    index,
                    name: t.name.clone(),
                    kind,
                    point: point(t.coordinates.as_ref()?),
                    magnitude: t.magnitude,
                    size: t.size_arcmin,
                })
            })
            .collect();
        if let Ok(profile) = client.active_profile().await {
            sky.site = observer(&profile.settings.0);
        }
        sky.field = client.framing_fov(&FieldRequest::default()).await.ok();
        Ok(sky)
    }
}
