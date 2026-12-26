// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Christian Wöhrle
// Ported-From: celestia-atlas@679cb16d0e1d177ccf830db543d1245047f0674e src/core/sky-survey.js

//! `HiPS` survey geometry for the CPU rasterizer, tile cache and atlas mesh.
//! Survey locations are metadata. Network access belongs to the daemon registry.

pub mod cache;
mod geometry;
mod raster;
mod viewport;
pub use geometry::Mapping;
pub use raster::{Coverage, Raster, Source};
pub use viewport::{View, Viewport};
#[cfg(test)]
mod tests;

/// Largest order supported by the reference renderer.
pub const MAX_ORDER: u8 = 24;

/// Invalid survey data or geometry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// Survey metadata outside the supported ranges.
    #[error("invalid survey {0}")]
    Config(&'static str),
    /// Invalid order or tile index.
    #[error("tile outside survey or HEALPix range")]
    Tile,
    /// Invalid viewport or sky position.
    #[error("invalid sky position or view")]
    Position,
}

/// `HiPS` raster orientation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Frame {
    /// Equatorial ICRS grid.
    Icrs,
    /// Galactic grid with FK5 J2000 as the intermediate frame.
    Galactic,
}

/// Raw metadata. Defaults match a 512-pixel JPEG equatorial survey.
#[derive(Debug, Clone)]
pub struct Config<'a> {
    /// Stable source identifier.
    pub key: &'a str,
    /// Tile root, without a template.
    pub url: &'a str,
    /// Coarsest available order.
    pub min_order: u8,
    /// Finest available order.
    pub max_order: u8,
    /// Side in pixels.
    pub tile_width: u16,
    /// Raster extension.
    pub format: &'a str,
    /// Survey coordinate system.
    pub frame: &'a str,
    /// Field width above which the survey is transparent.
    pub blend_start: f64,
    /// Field width at which the survey is opaque.
    pub blend_full: f64,
}

impl<'a> Config<'a> {
    /// Configure an equatorial JPEG survey with the standard fade range.
    #[must_use]
    pub const fn new(key: &'a str, url: &'a str, max_order: u8) -> Self {
        Self {
            key,
            url,
            max_order,
            min_order: 0,
            tile_width: 512,
            format: "jpg",
            frame: "ICRS",
            blend_start: 20.,
            blend_full: 10.,
        }
    }

    /// Normalize metadata before using it on a render path.
    ///
    /// # Errors
    /// Rejects missing source data, bad order ranges, unsupported grids, sizes or formats.
    pub fn validate(&self) -> Result<Survey, Error> {
        let key = self.key.trim();
        let url = self.url.trim().trim_end_matches('/');
        if key.is_empty() || url.is_empty() {
            return Err(Error::Config("source"));
        }
        if self.max_order > MAX_ORDER || self.min_order > self.max_order {
            return Err(Error::Config("order"));
        }
        if !(2..=2048).contains(&self.tile_width) || !self.tile_width.is_power_of_two() {
            return Err(Error::Config("tile width"));
        }
        if !(0.0..180.).contains(&self.blend_start)
            || !(0.0..self.blend_start).contains(&self.blend_full)
        {
            return Err(Error::Config("blend"));
        }
        let format = match self.format.trim().to_ascii_lowercase().as_str() {
            "jpeg" | "jpg" => "jpg",
            "png" => "png",
            "webp" => "webp",
            _ => return Err(Error::Config("format")),
        };
        let frame = match self.frame.trim().to_ascii_lowercase().as_str() {
            "icrs" | "j2000" | "equatorial" => Frame::Icrs,
            "galactic" => Frame::Galactic,
            _ => return Err(Error::Config("frame")),
        };
        Ok(Survey {
            key: key.into(),
            url: url.into(),
            format,
            frame,
            width: self.tile_width,
            min: self.min_order,
            max: self.max_order,
            start: self.blend_start,
            full: self.blend_full,
        })
    }
}

/// A checked NESTED tile address.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Tile {
    order: u8,
    index: u64,
}

impl Tile {
    /// Construct a valid tile.
    ///
    /// # Errors
    /// Rejects orders over 24 and indices outside the twelve base faces.
    pub fn new(order: u8, index: u64) -> Result<Self, Error> {
        if order > MAX_ORDER || index >= 12_u64 << (2 * order) {
            return Err(Error::Tile);
        }
        Ok(Self { order, index })
    }
    /// `HEALPix` order.
    #[must_use]
    pub const fn order(self) -> u8 {
        self.order
    }
    /// NESTED index.
    #[must_use]
    pub const fn index(self) -> u64 {
        self.index
    }
    /// Coarser tile covering this cell, if any.
    #[must_use]
    pub fn parent(self) -> Option<Self> {
        Some(Self {
            order: self.order.checked_sub(1)?,
            index: self.index >> 2,
        })
    }
    /// Cache key within a single survey.
    #[must_use]
    pub fn key(self) -> String {
        format!("{}:{}", self.order, self.index)
    }
    /// Key for a low-resolution Allsky preview.
    #[must_use]
    pub fn allsky_key(self) -> String {
        format!("allsky:{}", self.key())
    }
}

/// A normalized image survey.
#[derive(Debug, Clone)]
pub struct Survey {
    key: String,
    url: String,
    format: &'static str,
    frame: Frame,
    width: u16,
    min: u8,
    max: u8,
    start: f64,
    full: f64,
}

/// Orders to load together for a complete viewport.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budget {
    /// Detail level.
    pub target: u8,
    /// Parent preview level.
    pub preview: u8,
    /// Tiles required, possibly over budget at the minimum order.
    pub required: usize,
}

impl Survey {
    /// Source identifier.
    #[must_use]
    pub fn key(&self) -> &str {
        &self.key
    }
    /// Tile side in pixels.
    #[must_use]
    pub const fn width(&self) -> u16 {
        self.width
    }
    /// Survey sky frame.
    #[must_use]
    pub const fn frame(&self) -> Frame {
        self.frame
    }
    fn check(&self, order: u8) -> Result<(), Error> {
        if (self.min..=self.max).contains(&order) {
            Ok(())
        } else {
            Err(Error::Tile)
        }
    }
    /// Canonical relative path grouped into directories of 10,000.
    ///
    /// # Errors
    /// The order must be offered by this survey.
    pub fn path(&self, tile: Tile) -> Result<String, Error> {
        self.check(tile.order)?;
        Ok(format!(
            "Norder{}/Dir{}/Npix{}.{}",
            tile.order,
            tile.index / 10_000 * 10_000,
            tile.index,
            self.format
        ))
    }
    /// Tile URL under the configured root.
    ///
    /// # Errors
    /// The order must be offered by this survey.
    pub fn url(&self, tile: Tile) -> Result<String, Error> {
        Ok(format!("{}/{}", self.url, self.path(tile)?))
    }
    /// Approximate angular side of one pixel in degrees.
    ///
    /// # Errors
    /// Rejects orders outside this survey.
    pub fn pixel_scale(&self, order: u8) -> Result<f64, Error> {
        self.check(order)?;
        Ok(self.base_scale() / f64::from(1u32 << order))
    }
    fn base_scale(&self) -> f64 {
        (std::f64::consts::PI / 3.).sqrt().to_degrees() / f64::from(self.width)
    }
    /// Smoothstep opacity for the horizontal field in degrees.
    ///
    /// # Errors
    /// Field of view must be finite.
    pub fn opacity(&self, fov: f64) -> Result<f64, Error> {
        if !fov.is_finite() {
            return Err(Error::Position);
        }
        let t = ((self.start - fov) / (self.start - self.full)).clamp(0., 1.);
        Ok(t * t * (3. - 2. * t))
    }
    /// Continuous level matching a central viewport pixel.
    ///
    /// # Errors
    /// Requires a positive viewport width and a field strictly between zero and 180 degrees.
    pub fn exact_order(&self, fov: f64, pixels: u32) -> Result<f64, Error> {
        if pixels == 0 || !(fov > 0. && fov < 180.) {
            return Err(Error::Position);
        }
        let step = 2. * (fov.to_radians() / 2.).tan() / f64::from(pixels);
        Ok((self.base_scale() / step.atan().to_degrees().max(f64::EPSILON)).log2())
    }
    /// First available order at least as detailed as the viewport, capped at the survey maximum.
    ///
    /// # Errors
    /// Rejects an invalid viewport.
    pub fn select_order(&self, fov: f64, pixels: u32) -> Result<u8, Error> {
        let exact = self.exact_order(fov, pixels)? - 1e-12;
        Ok((self.min..=self.max)
            .find(|o| f64::from(*o) >= exact)
            .unwrap_or(self.max))
    }
    /// Whether an order-three Allsky thumbnail has enough resolution.
    ///
    /// # Errors
    /// Rejects an invalid viewport or fewer than two pixels per thumbnail side.
    pub fn allsky_sufficient(
        &self,
        fov: f64,
        pixels: u32,
        preview_width: u16,
    ) -> Result<bool, Error> {
        if preview_width < 2 {
            return Err(Error::Config("preview width"));
        }
        Ok(self.exact_order(fov, pixels)?
            <= 3. - (f64::from(self.width) / f64::from(preview_width)).log2() + 1e-12)
    }
    /// Reduce detail until the entire view fits or the minimum order is reached.
    ///
    /// # Errors
    /// Rejects unknown orders, a zero budget or overflowing tile counts.
    pub fn fit_budget(
        &self,
        preferred: u8,
        limit: usize,
        include_preview: bool,
        mut count: impl FnMut(u8) -> usize,
    ) -> Result<Budget, Error> {
        self.check(preferred)?;
        if limit == 0 {
            return Err(Error::Config("budget"));
        }
        let mut target = preferred;
        let mut detail = count(target);
        loop {
            let preview = target.saturating_sub(1).max(self.min);
            let extra = if include_preview && preview != target {
                count(preview)
            } else {
                0
            };
            let required = detail
                .checked_add(extra)
                .ok_or(Error::Config("tile count"))?;
            if required <= limit || target == self.min {
                return Ok(Budget {
                    target,
                    preview,
                    required,
                });
            }
            target = preview;
            detail = if include_preview {
                extra
            } else {
                count(target)
            };
        }
    }
}
