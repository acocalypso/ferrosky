// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Christian Wöhrle
// Ported-From: celestia-atlas@679cb16d0e1d177ccf830db543d1245047f0674e src/core/sky-survey.js

// Ported-From: celestia-atlas@679cb16d0e1d177ccf830db543d1245047f0674e src/core/landscape.js

use super::{Error, Mapping, Survey, Tile, Viewport};
use std::collections::{BTreeMap, BTreeSet};

/// Source of a decoded tile. Full tiles take precedence at equal order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Source {
    /// Individual survey image.
    Detail(Tile),
    /// Cell in the shared Allsky image.
    Allsky(Tile),
}

/// A borrowed rectangular window on tightly packed RGBA8 rows.
struct Image<'a> {
    pixels: &'a [[u8; 4]],
    stride: usize,
    start: usize,
    width: u16,
}

impl Image<'_> {
    // Pixel coordinates are clamped to the validated tile. Components are
    // normalized weighted averages in the byte range.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn sample(&self, point: Mapping, width: u16) -> [u8; 4] {
        let scale = f64::from(self.width) / f64::from(width);
        let last = self.width - 1;
        let [x, y] =
            [point.x, point.y].map(|v| ((v + 0.5) * scale - 0.5).clamp(0., f64::from(last)));
        let mut color = [0.; 3];
        let mut alpha = 0.;
        let taps = |v: f64| {
            [
                (v as usize, 1. - v.fract()),
                (usize::from((v as u16 + 1).min(last)), v.fract()),
            ]
        };
        for (row, wy) in taps(y) {
            for (col, wx) in taps(x) {
                let pixel = self.pixels[self.start + row * self.stride + col];
                let weight = f64::from(pixel[3]) / 255. * (wx * wy);
                alpha += weight;
                for (sum, c) in color.iter_mut().zip(pixel) {
                    *sum += f64::from(c) * weight;
                }
            }
        }
        if alpha == 0. {
            return [0; 4];
        }
        let [red, green, blue] = color.map(|c| (c / alpha).round() as u8);
        [red, green, blue, (alpha * 255.).round() as u8]
    }
}

/// Refinement requests and the exact cache entries touched by a raster.
#[derive(Default, Debug, PartialEq, Eq)]
pub struct Coverage {
    /// Missing detail tiles, even if a preview painted their pixels.
    pub missing: BTreeSet<Tile>,
    /// Entries actually sampled.
    pub used: BTreeSet<Source>,
}

/// Validated images for one survey and range of fallback orders.
pub struct Raster<'a> {
    view: Viewport<'a>,
    order: u8,
    minimum: u8,
    images: BTreeMap<Source, Image<'a>>,
}

impl<'a> Viewport<'a> {
    /// Prepare a renderer, reusing the discovery geometry.
    ///
    /// # Errors
    /// Invalid or inverted order range.
    pub fn raster(self, order: u8, minimum: u8) -> Result<Raster<'a>, Error> {
        self.survey.check(order)?;
        self.survey.check(minimum)?;
        if minimum > order {
            return Err(Error::Tile);
        }
        Ok(Raster {
            view: self,
            order,
            minimum,
            images: BTreeMap::new(),
        })
    }
}

impl<'a> Raster<'a> {
    /// Borrow a square tile or a window in an Allsky sheet. Stride and
    /// offsets are in pixels. No decoded data is copied.
    ///
    /// # Errors
    /// Bad tile order, size, stride, offset or backing length.
    pub fn insert(
        &mut self,
        source: Source,
        pixels: &'a [[u8; 4]],
        stride: usize,
        [left, top]: [usize; 2],
        width: u16,
    ) -> Result<(), Error> {
        let (Source::Detail(tile) | Source::Allsky(tile)) = source;
        let side = usize::from(width);
        if !(self.minimum..=self.order).contains(&tile.order)
            || !width.is_power_of_two()
            || width > self.view.survey.width
            || stride < side
            || left > stride - side
            || top
                .checked_add(side)
                .is_none_or(|rows| rows > pixels.len() / stride)
        {
            return Err(Error::Tile);
        }
        self.images.insert(
            source,
            Image {
                pixels,
                stride,
                start: top * stride + left,
                width,
            },
        );
        Ok(())
    }

    fn pixel(&self, ray: [f64; 3], coverage: &mut Coverage) -> [u8; 4] {
        let survey: &Survey = self.view.survey;
        let target = survey.map_vector(ray, self.order);
        let mut tile = target.tile;
        if !self.images.contains_key(&Source::Detail(tile)) {
            coverage.missing.insert(tile);
        }
        loop {
            for key in [Source::Detail(tile), Source::Allsky(tile)] {
                if let Some(image) = self.images.get(&key) {
                    coverage.used.insert(key);
                    let point = if tile == target.tile {
                        target
                    } else {
                        survey.map_vector(ray, tile.order)
                    };
                    return image.sample(point, survey.width);
                }
            }
            if tile.order == self.minimum {
                break;
            }
            let Some(parent) = tile.parent() else {
                break;
            };
            tile = parent;
        }
        [0; 4]
    }

    /// Render whole rows into caller-owned storage. Check cancellation
    /// between chunks and publish only after completing the final chunk.
    ///
    /// # Errors
    /// The chunk must be row-aligned and inside the image.
    pub fn rows(
        &self,
        start: u32,
        output: &mut [[u8; 4]],
        visible: impl Fn(u32, u32) -> bool,
        coverage: &mut Coverage,
    ) -> Result<(), Error> {
        let width = self.view.width as usize;
        if start > self.view.height
            || !output.len().is_multiple_of(width)
            || output.len() / width > (self.view.height - start) as usize
        {
            return Err(Error::Position);
        }
        for (y, row) in (start..self.view.height).zip(output.chunks_exact_mut(width)) {
            for (x, pixel) in (0..self.view.width).zip(row) {
                *pixel = if visible(x, y) {
                    self.pixel(self.view.ray(x, y), coverage)
                } else {
                    [0; 4]
                };
            }
        }
        Ok(())
    }
}
