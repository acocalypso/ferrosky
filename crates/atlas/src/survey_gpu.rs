// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Christian Wöhrle
// Copyright (c) 2026 Johannes
// Ported-From: celestia-atlas@0ab1fcfab5e4381fbbf2a0e2b8de83fe8c6867e0 src/core/sky-survey-webgl.js
// Ported-From: celestia-atlas@679cb16d0e1d177ccf830db543d1245047f0674e src/core/sky-survey-webgl.js

//! Curved survey meshes and a decoded texture budget for the wgpu compositor.
use crate::{Projection, View};
use ferrosky_hips::{Survey, Tile};
use std::collections::{BTreeMap, BTreeSet};

/// Draw a curved survey tile or a region of its fallback texture.
pub fn paint(
    canvas: &crate::render::Canvas<'_>,
    survey: &Survey,
    view: View,
    tile: Tile,
    texture: egui::TextureId,
    [base, scale]: [[f32; 2]; 2],
    color: egui::Color32,
) {
    Grid::new(survey, view, tile).paint(canvas, texture, [base, scale], color);
}

/// Sky directions for one tile. Only projection changes while the camera pans.
pub struct Grid {
    divisions: u32,
    points: Vec<Option<crate::Point>>,
}

impl Grid {
    /// Build once per survey, tile, equatorial frame and subdivision level.
    #[must_use]
    pub fn new(survey: &Survey, view: View, tile: Tile) -> Self {
        let divisions = divisions(view);
        let mut points = Vec::with_capacity(((divisions + 1) * (divisions + 1)) as usize);
        for row in 0..=divisions {
            for col in 0..=divisions {
                let [x, y] = [col, row].map(|n| f64::from(n) / f64::from(divisions));
                points.push(survey.direction(tile, x, y, view.center.frame).ok());
            }
        }
        Self { divisions, points }
    }

    /// Reproject a retained grid and draw a normalized texture subregion.
    pub fn paint(
        &self,
        canvas: &crate::render::Canvas<'_>,
        texture: egui::TextureId,
        [base, scale]: [[f32; 2]; 2],
        color: egui::Color32,
    ) {
        let (vertices, indices) = self.project(canvas.projection);
        let mut mesh = egui::Mesh::with_texture(texture);
        mesh.indices = indices;
        for vertex in vertices {
            #[allow(clippy::cast_possible_truncation)]
            let uv = vertex.uv.map(|n| n as f32);
            mesh.vertices.push(egui::epaint::Vertex {
                pos: canvas.screen(vertex.screen),
                uv: egui::pos2(base[0] + uv[0] * scale[0], base[1] + uv[1] * scale[1]),
                color,
            });
        }
        canvas.painter.add(mesh);
    }

    fn project(&self, camera: Projection) -> (Vec<Vertex>, Vec<u32>) {
        let divisions = self.divisions;
        let side = divisions + 1;
        let mut vertices = Vec::with_capacity((side * side) as usize);
        let mut indices = Vec::new();
        let mut grid = vec![None; (side * side) as usize];
        for row in 0..side {
            for col in 0..side {
                let uv = [col, row].map(|v| f64::from(v) / f64::from(divisions));
                let Some(screen) =
                    self.points[(row * side + col) as usize].and_then(|p| camera.project(p))
                else {
                    continue;
                };
                let idx = (row * side + col) as usize;
                grid[idx] = u32::try_from(vertices.len()).ok();
                vertices.push(Vertex { screen, uv });
                if col > 0 && row > 0 {
                    let above = idx - side as usize;
                    if let (Some(a), Some(b), Some(c), Some(d)) =
                        (grid[above - 1], grid[above], grid[idx - 1], grid[idx])
                    {
                        indices.extend([a, b, c, c, b, d]);
                    }
                }
            }
        }
        (vertices, indices)
    }
}
/// Mesh resolution selected for this camera.
#[must_use]
pub fn divisions(view: View) -> u32 {
    if view.fov > 80. {
        16
    } else if view.fov > 30. {
        12
    } else {
        8
    }
}
/// Reprojected tile vertex. UV coordinates are normalized within this tile.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vertex {
    /// Screen pixels in the atlas viewport.
    pub screen: [f64; 2],
    /// Local texture coordinates.
    pub uv: [f64; 2],
}

/// Subdivide a spherical tile into a grid of triangles. Keep vertices on
/// the original sphere so neighbouring tiles share their projected borders.
#[must_use]
pub fn mesh(survey: &Survey, view: View, tile: Tile) -> (Vec<Vertex>, Vec<u32>) {
    let Some(camera) = Projection::new(view) else {
        return (vec![], vec![]);
    };
    Grid::new(survey, view, tile).project(camera)
}
/// LRU for decoded image handles, charged in bytes rather than tile count.
pub struct Textures<T> {
    capacity: usize,
    used: usize,
    tick: u64,
    entries: BTreeMap<Tile, (T, usize, u64)>,
    ages: BTreeSet<(u64, Tile)>,
}

impl<T> Textures<T> {
    /// Start an empty cache with the specified byte ceiling.
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            used: 0,
            tick: 0,
            entries: BTreeMap::new(),
            ages: BTreeSet::new(),
        }
    }
    /// Resident bytes.
    #[must_use]
    pub const fn bytes(&self) -> usize {
        self.used
    }
    /// Promote a resident image without copying pixels.
    pub fn get(&mut self, key: Tile) -> Option<&T> {
        let (value, _, stamp) = self.entries.get_mut(&key)?;
        self.ages.remove(&(*stamp, key));
        self.tick += 1;
        *stamp = self.tick;
        self.ages.insert((*stamp, key));
        Some(value)
    }
    fn remove(&mut self, key: Tile) {
        if let Some((_, size, stamp)) = self.entries.remove(&key) {
            self.ages.remove(&(stamp, key));
            self.used -= size;
        }
    }
    /// Admit a decoded tile, releasing older textures before going over budget.
    pub fn insert(&mut self, key: Tile, data: T, size: usize) {
        if size > self.capacity || size == 0 {
            return;
        }
        self.remove(key);
        while self.used > self.capacity - size {
            let Some(&(_, old)) = self.ages.first() else {
                break;
            };
            self.remove(old);
        }
        self.tick += 1;
        self.entries.insert(key, (data, size, self.tick));
        self.ages.insert((self.tick, key));
        self.used += size;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn curved_mesh_and_texture_budget() {
        let view = View {
            center: crate::j2000(83.819, -5.39),
            fov: 5.,
            rotation: 43.,
            mirror: true,
            canvas: [800, 450],
        };
        let survey = ferrosky_hips::Config::new("dss", "local", 9)
            .validate()
            .unwrap();
        let tile = survey.locate(view.center, 4).unwrap().tile;
        let (vertices, indices) = mesh(&survey, view, tile);
        assert_eq!(vertices.len(), 81);
        let grid = Grid::new(&survey, view, tile);
        let moved = View {
            center: crate::j2000(84., -5.),
            rotation: 71.,
            ..view
        };
        let (cached, triangles) = grid.project(Projection::new(moved).unwrap());
        let (fresh, expected) = mesh(&survey, moved, tile);
        assert_eq!(triangles, expected);
        assert_eq!(cached.len(), fresh.len());
        assert_eq!(cached, fresh);
        assert_eq!(indices.len(), 384);
        let mut textures = Textures::new(8);
        let parent = tile.parent().unwrap();
        let coarse = parent.parent().unwrap();
        textures.insert(tile, 1, 4);
        textures.insert(parent, 2, 4);
        assert_eq!(textures.get(tile), Some(&1));
        textures.insert(coarse, 3, 4);
        assert_eq!(textures.get(parent), None);
        assert_eq!(textures.bytes(), 8);
    }
}
