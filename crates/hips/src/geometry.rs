// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Christian Wöhrle
// Ported-From: celestia-atlas@679cb16d0e1d177ccf830db543d1245047f0674e src/core/sky-survey.js

//! NESTED `HEALPix` geometry. `HiPS` image columns follow the face Y axis.

use super::{Error, Frame, Survey, Tile};
use ferrosky_astrometry::coords_atlas::{
    EquatorialCoordinates, EquatorialFrame, transform_equatorial_vector_frame, validate_equatorial,
};
use std::f64::consts::FRAC_PI_2;

/// Image address of a sky direction.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mapping {
    /// NESTED cell.
    pub tile: Tile,
    /// Integer column for nearest sampling.
    pub column: u16,
    /// Integer row for nearest sampling.
    pub row: u16,
    /// Fractional pixel column clipped to the tile.
    pub x: f64,
    /// Fractional pixel row clipped to the tile.
    pub y: f64,
}

const GALACTIC: [[f64; 3]; 3] = [
    [-0.054_875_560_4, -0.873_437_090_2, -0.483_835_015_5],
    [0.494_109_427_9, -0.444_829_63, 0.746_982_244_5],
    [-0.867_666_149, -0.198_076_373_4, 0.455_983_776_2],
];

fn rotate(v: [f64; 3], inverse: bool) -> [f64; 3] {
    std::array::from_fn(|i| {
        (0..3)
            .map(|j| {
                v[j] * if inverse {
                    GALACTIC[j][i]
                } else {
                    GALACTIC[i][j]
                }
            })
            .sum()
    })
}

fn nested(x: u64, y: u64, order: u8) -> u64 {
    let mut index = 0;
    for bit in 0..order {
        index |= ((x >> bit) & 1) << (2 * bit);
        index |= ((y >> bit) & 1) << (2 * bit + 1);
    }
    index
}

fn split(index: u64, order: u8) -> (u32, u32) {
    let mut x = 0;
    let mut y = 0;
    for bit in 0..order {
        x |= u32::from(index & (1 << (2 * bit)) != 0) << bit;
        y |= u32::from(index & (1 << (2 * bit + 1)) != 0) << bit;
    }
    (x, y)
}

// At most 24 order bits plus 11 tile-width bits. All integer grid
// coordinates fit exactly in a double, including the two polar caps.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn face_position([x, y, z]: [f64; 3], side: f64) -> (u64, [f64; 2], [f64; 2]) {
    let z = (z / x.hypot(y).hypot(z)).clamp(-1., 1.);
    let turns = (y.atan2(x) / FRAC_PI_2).rem_euclid(4.);
    if z.abs() <= 2. / 3. {
        let ascending = side * (0.5 + turns - z * 0.75);
        let descending = side * (0.5 + turns + z * 0.75);
        let af = (ascending.floor() / side).floor() as u64;
        let df = (descending.floor() / side).floor() as u64;
        let face = match af.cmp(&df) {
            std::cmp::Ordering::Equal => af % 4 + 4,
            std::cmp::Ordering::Less => af % 4,
            std::cmp::Ordering::Greater => df % 4 + 8,
        };
        (
            face,
            [
                descending.floor() % side,
                side - ascending.floor() % side - 1.,
            ],
            [descending % side - 0.5, side - ascending % side - 0.5],
        )
    } else {
        let quadrant = turns.floor().min(3.);
        let radius = side * (3. * (1. - z.abs())).sqrt();
        let ascending = (turns - quadrant) * radius;
        let descending = (1. - (turns - quadrant)) * radius;
        let asc_pixel = ascending.floor().min(side - 1.);
        let desc_pixel = descending.floor().min(side - 1.);
        if z >= 0. {
            (
                quadrant as u64,
                [side - desc_pixel - 1., side - asc_pixel - 1.],
                [side - descending - 0.5, side - ascending - 0.5],
            )
        } else {
            (
                quadrant as u64 + 8,
                [asc_pixel, desc_pixel],
                [ascending - 0.5, descending - 0.5],
            )
        }
    }
}

impl Survey {
    fn intermediate(&self) -> EquatorialFrame {
        match self.frame {
            Frame::Icrs => EquatorialFrame::Icrs,
            Frame::Galactic => EquatorialFrame::J2000,
        }
    }

    /// Convert a tagged direction to a tile and nearest and fractional pixel coordinates.
    ///
    /// # Errors
    /// The order must be available and the input coordinates valid.
    pub fn locate(&self, point: EquatorialCoordinates, order: u8) -> Result<Mapping, Error> {
        self.check(order)?;
        let point = validate_equatorial(point).map_err(|_| Error::Position)?;
        let (sin_ra, cos_ra) = point.ra_deg.to_radians().sin_cos();
        let (sin_dec, cos_dec) = point.dec_deg.to_radians().sin_cos();
        let v = self.convert([cos_dec * cos_ra, cos_dec * sin_ra, sin_dec], point.frame)?;
        Ok(self.map_vector(v, order))
    }

    pub(super) fn convert(&self, v: [f64; 3], frame: EquatorialFrame) -> Result<[f64; 3], Error> {
        let vector = transform_equatorial_vector_frame(v, frame, self.intermediate())
            .map_err(|_| Error::Position)?;
        Ok(if self.frame == Frame::Galactic {
            rotate(vector, false)
        } else {
            vector
        })
    }

    // Only the integer parts of bounded nonnegative face and pixel coordinates are used.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub(super) fn map_vector(&self, v: [f64; 3], order: u8) -> Mapping {
        let width = f64::from(self.width);
        let side = f64::from(1u32 << order) * width;
        let (face, ij, natural) = face_position(v, side);
        let [i, j] = ij.map(|n| n.clamp(0., side - 1.));
        let tx = (i / width).floor();
        let ty = (j / width).floor();
        let index = (face << (2 * order)) | nested(tx as u64, ty as u64, order);
        Mapping {
            tile: Tile { order, index },
            column: (j % width) as u16,
            row: (i % width) as u16,
            x: (natural[1] - ty * width).clamp(0., width - 1.),
            y: (natural[0] - tx * width).clamp(0., width - 1.),
        }
    }

    /// Inverse image mapping for the curved tile mesh. UVs are clamped to the cell.
    ///
    /// # Errors
    /// The order must be available and both offsets finite.
    pub fn direction(
        &self,
        tile: Tile,
        horizontal: f64,
        vertical: f64,
        frame: EquatorialFrame,
    ) -> Result<EquatorialCoordinates, Error> {
        self.check(tile.order)?;
        if !horizontal.is_finite() || !vertical.is_finite() {
            return Err(Error::Position);
        }
        let face = usize::try_from(tile.index >> (2 * tile.order)).map_err(|_| Error::Tile)?;
        let (tx, ty) = split(tile.index, tile.order);
        // Work in tile units. The half-pixel terms cancel in the ring equations.
        let side = f64::from(1u32 << tile.order);
        let x = f64::from(tx) + vertical.clamp(0., 1.);
        let y = f64::from(ty) + horizontal.clamp(0., 1.);
        let ring = [2., 3., 4.][face / 4] * side - x - y;
        let origin = [1., 3., 5., 7., 0., 2., 4., 6., 1., 3., 5., 7.][face];
        let (radius, z) = if ring < side {
            (ring, 1. - (ring / side).powi(2) / 3.)
        } else if ring > 3. * side {
            let south_radius = 4. * side - ring;
            (south_radius, -1. + (south_radius / side).powi(2) / 3.)
        } else {
            (side, (2. * side - ring) * 2. / (3. * side))
        };
        let angle = (origin + (x - y) / radius.max(f64::EPSILON)) * FRAC_PI_2 / 2.;
        let radial = (1. - z * z).max(0.).sqrt();
        let vector = [radial * angle.cos(), radial * angle.sin(), z];
        let vector = if self.frame == Frame::Galactic {
            rotate(vector, true)
        } else {
            vector
        };
        let [x, y, z] = transform_equatorial_vector_frame(vector, self.intermediate(), frame)
            .map_err(|_| Error::Position)?;
        Ok(EquatorialCoordinates {
            ra_deg: y.atan2(x).to_degrees().rem_euclid(360.),
            dec_deg: z.atan2(x.hypot(y)).to_degrees(),
            frame,
        })
    }
}
