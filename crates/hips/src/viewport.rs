// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Christian Wöhrle
// Ported-From: celestia-atlas@679cb16d0e1d177ccf830db543d1245047f0674e src/core/sky-survey.js

// Ported-From: celestia-atlas@679cb16d0e1d177ccf830db543d1245047f0674e src/core/landscape.js
use super::{Error, Survey, Tile};
use ferrosky_astrometry::coords_atlas::{EquatorialCoordinates, validate_equatorial};
use std::collections::BTreeSet;

/// Tangent-plane camera with horizontal field of view.
#[derive(Clone, Copy, Debug)]
pub struct View {
    /// Pointing and coordinate epoch.
    pub center: EquatorialCoordinates,
    /// Horizontal field of view, in degrees.
    pub fov: f64,
    /// Clockwise field rotation in degrees.
    pub rotation: f64,
    /// Reverse screen X before rotation.
    pub mirror: bool,
    /// Canvas width and height in screen pixels.
    pub canvas: [u32; 2],
}

/// Pixel-centre rays transformed once into the survey frame.
pub struct Viewport<'a> {
    pub(super) survey: &'a Survey,
    pub(super) width: u32,
    pub(super) height: u32,
    first: [f64; 3],
    across: [f64; 3],
    down: [f64; 3],
}

impl Survey {
    /// Prepare a CPU raster at the requested width, preserving canvas aspect.
    ///
    /// # Errors
    /// Invalid coordinates, projection or dimensions.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub fn viewport(&self, view: View, width: u32) -> Result<Viewport<'_>, Error> {
        let [cw, ch] = view.canvas;
        let center = validate_equatorial(view.center).map_err(|_| Error::Position)?;
        if cw == 0
            || ch == 0
            || width == 0
            || !view.rotation.is_finite()
            || !(view.fov > 0. && view.fov < 180.)
        {
            return Err(Error::Position);
        }
        let aspect = f64::from(ch) / f64::from(cw);
        let rows = (aspect * f64::from(width)).round().max(1.);
        if rows > f64::from(u32::MAX) {
            return Err(Error::Position);
        }
        let height = rows as u32;
        let (sr, cr) = center.ra_deg.to_radians().sin_cos();
        let (sd, cd) = center.dec_deg.to_radians().sin_cos();
        let (sin, cos) = view.rotation.to_radians().sin_cos();
        let axis = [cd * cr, cd * sr, sd];
        let east = [-sr, cr, 0.];
        let north = [-sd * cr, -sd * sr, cd];
        let span = 2. * (view.fov.to_radians() / 2.).tan();
        let dx = if view.mirror { -span } else { span } / f64::from(width);
        let dy = -span * aspect / rows;
        let across = std::array::from_fn(|i| dx * (cos * east[i] - sin * north[i]));
        let down = std::array::from_fn(|i| dy * (sin * east[i] + cos * north[i]));
        let first = std::array::from_fn(|i| {
            axis[i] + (1. - f64::from(width)) * 0.5 * across[i] + (1. - rows) * 0.5 * down[i]
        });
        Ok(Viewport {
            survey: self,
            width,
            height,
            first: self.convert(first, center.frame)?,
            across: self.convert(across, center.frame)?,
            down: self.convert(down, center.frame)?,
        })
    }
}

fn samples(len: u32, step: u32) -> impl Iterator<Item = u32> {
    (0..len - 1)
        .step_by(step as usize)
        .chain(std::iter::once(len - 1))
}

impl Viewport<'_> {
    /// Width and height of the output image.
    #[must_use]
    pub const fn size(&self) -> [u32; 2] {
        [self.width, self.height]
    }
    pub(super) fn ray(&self, x: u32, y: u32) -> [f64; 3] {
        std::array::from_fn(|i| {
            self.first[i] + f64::from(y) * self.down[i] + f64::from(x) * self.across[i]
        })
    }
    /// Return sorted visible tiles. Step one covers every visible raster pixel.
    /// Use the same horizon mask for discovery and rendering.
    ///
    /// # Errors
    /// Unavailable order or zero sample step.
    pub fn discover(
        &self,
        order: u8,
        step: u32,
        visible: impl Fn(u32, u32) -> bool,
    ) -> Result<BTreeSet<Tile>, Error> {
        self.survey.check(order)?;
        if step == 0 {
            return Err(Error::Config("sample step"));
        }
        let mut tiles = BTreeSet::new();
        for y in samples(self.height, step) {
            for x in samples(self.width, step) {
                if visible(x, y) {
                    tiles.insert(self.survey.map_vector(self.ray(x, y), order).tile);
                }
            }
        }
        Ok(tiles)
    }
}
