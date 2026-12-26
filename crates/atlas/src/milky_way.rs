// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Christian Wöhrle
// Ported-From: celestia-atlas@679cb16d0e1d177ccf830db543d1245047f0674e milky-way-renderer.js

//! Equirectangular Galactic panorama. The upstream procedural background is
//! downsampled to 1024 x 512. It contains no scientific survey pixels.
#![allow(clippy::cast_possible_truncation)] // UVs and vertex coordinates are GPU floats.
use crate::{Point, constellations::vector, render::Canvas};
use egui::{Color32, Mesh, TextureHandle, pos2, vec2};

fn galactic(point: Point) -> [f64; 2] {
    let [x, y, z] = vector(point);
    let gx = -0.054_875_560_4 * x - 0.873_437_090_2 * y - 0.483_835_015_5 * z;
    let gy = 0.494_109_427_9 * x - 0.444_829_630_0 * y + 0.746_982_244_5 * z;
    let gz = -0.867_666_149 * x - 0.198_076_373_4 * y + 0.455_983_776_2 * z;
    [
        0.5 + gy.atan2(gx) / std::f64::consts::TAU,
        0.5 - gz.clamp(-1., 1.).asin() / std::f64::consts::PI,
    ]
}
pub(crate) fn draw(c: &Canvas<'_>, night: bool) {
    let ctx = c.painter.ctx();
    let key = egui::Id::unique("ferrosky.milky-way");
    let handle = ctx
        .data(|d| d.get_temp::<TextureHandle>(key))
        .unwrap_or_else(|| {
            let img = image::load_from_memory(include_bytes!("../milky-way.png"))
                .expect("embedded panorama")
                .into_rgba8();
            let handle = ctx.load_texture(
                "Milky Way",
                egui::ColorImage::from_rgba_unmultiplied([1024, 512], img.as_raw()),
                egui::TextureOptions::LINEAR_REPEAT,
            );
            ctx.data_mut(|d| d.insert_temp(key, handle.clone()));
            handle
        });
    let tint = if night {
        Color32::from_rgba_premultiplied(130, 0, 0, 130)
    } else {
        Color32::from_white_alpha(130)
    };
    panorama(c, &handle, tint, galactic);
}

/// Sample a horizontally repeating panorama, unwrapping each cell across the seam.
pub fn panorama(
    c: &Canvas<'_>,
    handle: &TextureHandle,
    tint: Color32,
    map: impl Fn(Point) -> [f64; 2],
) {
    let mut mesh = Mesh::with_texture(handle.id());
    let step = c.rect.size() / vec2(48., 30.);
    let margin = 0.5 / handle.resolution_vec2().y;
    let row = |y: u16| -> [_; 49] {
        std::array::from_fn(|x| {
            let delta = step * vec2(x as f32, f32::from(y));
            let [u, v] = map(c
                .projection
                .unproject([f64::from(delta.x), f64::from(delta.y)]));
            (
                c.rect.min + delta,
                pos2(u as f32, (v as f32).clamp(margin, 1. - margin)),
            )
        })
    };
    let mut prev = row(0);
    for y in 1..=30 {
        let next = row(y);
        for x in 0..48 {
            let start = mesh.vertices.len() as u32;
            for (pos, mut uv) in [prev[x], prev[x + 1], next[x], next[x + 1]] {
                uv.x -= (uv.x - prev[x].1.x).round();
                mesh.vertices.push(egui::epaint::Vertex {
                    pos,
                    uv,
                    color: tint,
                });
            }
            mesh.indices.extend([0, 1, 2, 2, 1, 3].map(|i| i + start));
        }
        prev = next;
    }
    c.painter.add(mesh);
}

#[test]
fn galactic_texture_orientation() {
    for (lon, lat) in [(0., 0.), (90., 30.), (-90., -30.)] {
        let [u, v] = galactic(crate::reference_lines::Plane::Galactic.point(lon, lat));
        assert!((u - 0.5 - lon / 360.).abs() < 1e-6);
        assert!((v - 0.5 + lat / 180.).abs() < 1e-6);
    }
}
