// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Celestial TAN world coordinates, with optional SIP forward distortion.

use std::collections::BTreeMap;
use std::io::{self, Read};

use crate::Optics;
use ferrosky_core::coords::{Epoch, Equatorial};
use ferrosky_core::units::Angle;
use ferrosky_imageio::fits::{CARD_LEN, CardValue, header::parse_card};
use thiserror::Error;

const MAX_CARDS: usize = 16_384;
pub(crate) const MAX_INI_BYTES: u64 = 256 * 1024;

/// Invalid or unsupported solver coordinates.
#[derive(Debug, Error)]
pub enum WcsError {
    /// A header could not be read.
    #[error("could not read WCS header: {0}")]
    Read(#[from] io::Error),
    /// A required header card was absent.
    #[error("missing WCS keyword {0}")]
    Missing(&'static str),
    /// A numeric or structural value was invalid.
    #[error("invalid WCS {0}")]
    Invalid(&'static str),
    /// This celestial projection, frame, or unit is unavailable.
    #[error("unsupported WCS {0}")]
    Unsupported(&'static str),
    /// ASTAP explicitly reported that it did not solve the image.
    #[error("ASTAP did not solve the image: {0}")]
    NotSolved(String),
}

/// Sign of the image-to-sky mapping in FITS pixel coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Parity {
    /// Increasing image axes preserve the east/north orientation.
    Positive,
    /// Increasing image axes reverse the east/north orientation.
    Negative,
    /// This provider does not report image parity.
    Unknown,
}

/// Celestial geometry evaluated at the image center.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Geometry {
    /// Geometric image center, using equatorial J2000 coordinates.
    pub center: Equatorial,
    /// Scale along the increasing FITS X and Y axes, in arcseconds per pixel.
    pub scale_arcsec_per_px: [f64; 2],
    /// Direction of the increasing FITS Y axis, east of north.
    pub position_angle: Angle,
    /// Orientation of the image axes relative to east and north.
    pub parity: Parity,
}

#[derive(Debug, Clone, PartialEq)]
struct Term {
    powers: [i32; 2],
    coefficient: f64,
}

#[derive(Debug, Clone, PartialEq)]
struct Sip {
    x: Vec<Term>,
    y: Vec<Term>,
}

/// TAN celestial WCS for an image. Pixel coordinates are one-based FITS coordinates.
#[derive(Debug, Clone, PartialEq)]
pub struct Wcs {
    /// Sky position at the reference pixel.
    pub reference: Equatorial,
    /// FITS coordinates of the reference pixel (CRPIX).
    pub reference_pixel: [f64; 2],
    /// Linear mapping from SIP-corrected pixel offsets to the tangent plane, in degrees.
    pub cd_deg_per_px: [[f64; 2]; 2],
    sip: Option<Sip>,
}

impl Wcs {
    /// Parses a celestial WCS from the primary FITS header without reading pixel data.
    pub fn from_fits(reader: impl Read) -> Result<Self, WcsError> {
        Self::from_header(&Header::from_fits(reader)?)
    }

    /// Parses ASTAP's key/value result and verifies its success flag.
    pub fn from_astap_ini(read: impl Read) -> Result<Self, WcsError> {
        let mut input = String::new();
        read.take(MAX_INI_BYTES + 1).read_to_string(&mut input)?;
        if input.len() as u64 > MAX_INI_BYTES {
            return Err(WcsError::Invalid("ASTAP output length"));
        }
        let mut header = Header::default();
        for line in input.trim_start_matches('\u{feff}').lines() {
            if let Some((key, value)) = line.split_once('=') {
                let key = key.trim();
                if !key.is_empty() {
                    header
                        .0
                        .entry(key.to_ascii_uppercase())
                        .or_insert_with(|| CardValue::Str(value.trim().to_owned()));
                }
            }
        }
        if header.text("PLTSOLVD") != Some("T") {
            let reason = header
                .text("ERROR")
                .or_else(|| header.text("WARNING"))
                .filter(|message| !message.is_empty())
                .unwrap_or("missing success flag");
            return Err(WcsError::NotSolved(reason.chars().take(512).collect()));
        }
        if !header.0.contains_key("CTYPE1") && !header.0.contains_key("CTYPE2") {
            header
                .0
                .insert("CTYPE1".into(), CardValue::Str("RA---TAN".into()));
            header
                .0
                .insert("CTYPE2".into(), CardValue::Str("DEC--TAN".into()));
        }
        Self::from_header(&header)
    }

    fn from_header(header: &Header) -> Result<Self, WcsError> {
        let sip = spatial_axes(header)?;
        let units = [
            degrees_per_unit(header, "CUNIT1")?,
            degrees_per_unit(header, "CUNIT2")?,
        ];
        let ra = header.number("CRVAL1")? * units[0];
        let dec = header.number("CRVAL2")? * units[1];
        if !ra.is_finite() || !(-90.0..=90.0).contains(&dec) {
            return Err(WcsError::Invalid("reference coordinate"));
        }
        let reference = Equatorial {
            ra: Angle::from_deg(ra.rem_euclid(360.0)),
            dec: Angle::from_deg(dec),
            epoch: Epoch::J2000,
        };
        let reference_pixel = [header.number("CRPIX1")?, header.number("CRPIX2")?];
        let mut cd = linear(header)?;
        for (row, unit) in cd.iter_mut().zip(units) {
            for value in row {
                *value *= unit;
            }
        }
        let determinant = determinant(cd);
        if !determinant.is_finite() || determinant == 0.0 {
            return Err(WcsError::Invalid("linear transform"));
        }
        Ok(Self {
            reference,
            reference_pixel,
            cd_deg_per_px: cd,
            sip,
        })
    }

    /// Projects a finite FITS pixel coordinate to its J2000 sky position.
    pub fn sky_at(&self, pixel: [f64; 2]) -> Result<Equatorial, WcsError> {
        let [reference_x, reference_y] = self.reference_pixel;
        let [offset_x, offset_y] = [pixel[0] - reference_x, pixel[1] - reference_y];
        let [x, y] = if let Some(sip) = &self.sip {
            [
                offset_x + polynomial(&sip.x, offset_x, offset_y),
                offset_y + polynomial(&sip.y, offset_x, offset_y),
            ]
        } else {
            [offset_x, offset_y]
        };
        let [[xx, xy], [yx, yy]] = self.cd_deg_per_px;
        let xi = (xx * x + xy * y).to_radians();
        let eta = (yx * x + yy * y).to_radians();
        if !xi.is_finite() || !eta.is_finite() {
            return Err(WcsError::Invalid("projected coordinate"));
        }
        let (sin_dec, cos_dec) = self.reference.dec.rad().sin_cos();
        let base = cos_dec - eta * sin_dec;
        let ra = self.reference.ra.rad() + xi.atan2(base);
        let dec = (sin_dec + eta * cos_dec).atan2(base.hypot(xi));
        Ok(Equatorial {
            ra: Angle::from_rad(ra).wrap_0_360(),
            dec: Angle::from_rad(dec),
            epoch: Epoch::J2000,
        })
    }

    /// Computes position, scale, and orientation at the geometric image center.
    pub fn geometry(&self, width: u32, height: u32) -> Result<Geometry, WcsError> {
        if width == 0 || height == 0 {
            return Err(WcsError::Invalid("image dimensions"));
        }
        let pixel = [
            f64::midpoint(f64::from(width), 1.0),
            f64::midpoint(f64::from(height), 1.0),
        ];
        let center = self.sky_at(pixel)?;
        let horizontal = self.sky_at([pixel[0] + 1.0, pixel[1]])?;
        let vertical = self.sky_at([pixel[0], pixel[1] + 1.0])?;
        let (az_x, scale_x) = offset(center, horizontal);
        let (az_y, scale_y) = offset(center, vertical);
        let orientation = (az_x - az_y).sin();
        if scale_x <= 0.0 || scale_y <= 0.0 || orientation.abs() < f64::EPSILON {
            return Err(WcsError::Invalid("local image geometry"));
        }
        Ok(Geometry {
            center,
            scale_arcsec_per_px: [
                Angle::from_rad(scale_x).arcsec(),
                Angle::from_rad(scale_y).arcsec(),
            ],
            position_angle: Angle::from_rad(az_y).wrap_0_360(),
            parity: if orientation > 0.0 {
                Parity::Positive
            } else {
                Parity::Negative
            },
        })
    }
}

fn offset(origin: Equatorial, point: Equatorial) -> (f64, f64) {
    let delta = (point.ra - origin.ra).wrap_pm180().rad();
    let (sin1, cos1) = origin.dec.rad().sin_cos();
    let (sin2, cos2) = point.dec.rad().sin_cos();
    let east = delta.sin() * cos2;
    let north = cos1 * sin2 - sin1 * cos2 * delta.cos();
    (
        east.atan2(north),
        east.hypot(north)
            .atan2(sin1 * sin2 + cos1 * cos2 * delta.cos()),
    )
}

fn polynomial(terms: &[Term], x: f64, y: f64) -> f64 {
    terms
        .iter()
        .map(|term| term.coefficient * x.powi(term.powers[0]) * y.powi(term.powers[1]))
        .sum()
}

fn determinant([[a, b], [c, d]]: [[f64; 2]; 2]) -> f64 {
    a * d - b * c
}

fn degrees_per_unit(header: &Header, key: &'static str) -> Result<f64, WcsError> {
    match header.text(key) {
        None if !header.0.contains_key(key) => Ok(1.0),
        Some("" | "deg" | "degree" | "degrees") => Ok(1.0),
        Some("rad" | "radian" | "radians") => Ok(1.0_f64.to_degrees()),
        _ => Err(WcsError::Unsupported("angular unit")),
    }
}

fn spatial_axes(header: &Header) -> Result<Option<Sip>, WcsError> {
    if let Some(system) = header.text("RADESYS").or_else(|| header.text("RADECSYS"))
        && !(system.eq_ignore_ascii_case("ICRS") || system.eq_ignore_ascii_case("FK5"))
    {
        return Err(WcsError::Unsupported("celestial reference frame"));
    }
    if header
        .optional_number("EQUINOX")?
        .is_some_and(|value| (value - 2000.0).abs() > 1e-8)
    {
        return Err(WcsError::Unsupported("celestial reference epoch"));
    }
    if header
        .optional_number("LONPOLE")?
        .is_some_and(|pole| (pole.rem_euclid(360.0) - 180.0).abs() > 1e-8)
    {
        return Err(WcsError::Unsupported(
            "nonstandard TAN longitude of the native pole",
        ));
    }
    match (header.text("CTYPE1"), header.text("CTYPE2")) {
        (Some("RA---TAN"), Some("DEC--TAN")) => Ok(None),
        (Some("RA---TAN-SIP"), Some("DEC--TAN-SIP")) => Ok(Some(Sip {
            x: sip_terms(header, "A_ORDER", 'A')?,
            y: sip_terms(header, "B_ORDER", 'B')?,
        })),
        _ => Err(WcsError::Unsupported("projection or axis order")),
    }
}

fn sip_terms(header: &Header, key: &'static str, axis: char) -> Result<Vec<Term>, WcsError> {
    let order = header.number(key)?;
    if !(2.0..=9.0).contains(&order) || order.fract().abs() > f64::EPSILON {
        return Err(WcsError::Invalid("SIP order"));
    }
    let order = order as i32;
    let mut terms = Vec::new();
    for x in 0..=order {
        for y in 0..=order - x {
            if x + y < 2 {
                continue;
            }
            let name = format!("{axis}_{x}_{y}");
            if let Some(value) = header.0.get(&name) {
                let coefficient = numeric(value).ok_or(WcsError::Invalid("SIP coefficient"))?;
                terms.push(Term {
                    powers: [x, y],
                    coefficient,
                });
            }
        }
    }
    Ok(terms)
}

fn linear(header: &Header) -> Result<[[f64; 2]; 2], WcsError> {
    let cd = [["CD1_1", "CD1_2"], ["CD2_1", "CD2_2"]];
    if cd.iter().flatten().any(|key| header.0.contains_key(*key)) {
        return matrix(header, cd, [[0.0; 2]; 2]);
    }
    let scale_x = header.number("CDELT1")?;
    let scale_y = header.number("CDELT2")?;
    let pc = [["PC1_1", "PC1_2"], ["PC2_1", "PC2_2"]];
    if pc.iter().flatten().any(|key| header.0.contains_key(*key)) {
        let [[a, b], [c, d]] = matrix(header, pc, [[1.0, 0.0], [0.0, 1.0]])?;
        return Ok([[scale_x * a, scale_x * b], [scale_y * c, scale_y * d]]);
    }
    let rotation = header
        .optional_number("CROTA2")?
        .unwrap_or_default()
        .to_radians();
    let (sin, cos) = rotation.sin_cos();
    Ok([
        [scale_x * cos, -scale_y * sin],
        [scale_x * sin, scale_y * cos],
    ])
}

fn matrix(
    header: &Header,
    keys: [[&'static str; 2]; 2],
    defaults: [[f64; 2]; 2],
) -> Result<[[f64; 2]; 2], WcsError> {
    let mut result = defaults;
    for (row, keys) in result.iter_mut().zip(keys) {
        for (value, key) in row.iter_mut().zip(keys) {
            *value = header.optional_number(key)?.unwrap_or(*value);
        }
    }
    Ok(result)
}

#[derive(Default)]
struct Header(BTreeMap<String, CardValue>);

impl Header {
    fn from_fits(mut reader: impl Read) -> Result<Self, WcsError> {
        let mut header = Self::default();
        let mut image = [0; CARD_LEN];
        for index in 0..MAX_CARDS {
            reader.read_exact(&mut image)?;
            if !image.is_ascii() {
                return Err(WcsError::Invalid("non-ASCII FITS card"));
            }
            if image.starts_with(b"END     ") {
                return Ok(header);
            }
            if let Some(card) = parse_card(&image) {
                if index == 0 && (card.key != "SIMPLE" || card.value != CardValue::Bool(true)) {
                    return Err(WcsError::Invalid("primary FITS header"));
                }
                header.0.entry(card.key).or_insert(card.value);
            } else if index == 0 {
                return Err(WcsError::Invalid("primary FITS header"));
            }
        }
        Err(WcsError::Invalid("FITS header length"))
    }

    fn text(&self, key: &str) -> Option<&str> {
        match self.0.get(key) {
            Some(CardValue::Str(text)) => Some(text.trim().trim_matches('\'').trim()),
            _ => None,
        }
    }

    fn number(&self, key: &'static str) -> Result<f64, WcsError> {
        self.optional_number(key)?.ok_or(WcsError::Missing(key))
    }

    fn optional_number(&self, key: &'static str) -> Result<Option<f64>, WcsError> {
        self.0
            .get(key)
            .map(|value| numeric(value).ok_or(WcsError::Invalid(key)))
            .transpose()
    }

    fn positive_dimension(&self, key: &'static str) -> Result<u32, WcsError> {
        match self.0.get(key) {
            Some(CardValue::Int(value)) => u32::try_from(*value)
                .ok()
                .filter(|value| *value > 0)
                .ok_or(WcsError::Invalid(key)),
            Some(_) => Err(WcsError::Invalid(key)),
            None => Err(WcsError::Missing(key)),
        }
    }
}

fn numeric(value: &CardValue) -> Option<f64> {
    let number = match value {
        CardValue::Int(number) => *number as f64,
        CardValue::Float(number) => *number,
        CardValue::Bool(_) => return None,
        CardValue::Str(number) => number.replace(['D', 'd'], "E").parse().ok()?,
    };
    number.is_finite().then_some(number)
}

/// Geometry and size in pixels of a FITS picture whose header has celestial coordinates. No
/// pixel data is read.
///
/// # Errors
/// The header is broken, or it has no coordinates this crate understands.
pub fn header_geometry(reader: impl Read) -> Result<(Geometry, [u32; 2]), WcsError> {
    let header = Header::from_fits(reader)?;
    let size = image_dimensions(&header)?;
    let geometry = Wcs::from_header(&header)?.geometry(size[0], size[1])?;
    Ok((geometry, size))
}

pub(crate) fn dimensions(reader: impl Read) -> Result<[u32; 2], WcsError> {
    let header = Header::from_fits(reader)?;
    image_dimensions(&header)
}

pub(crate) struct ImageSpecs {
    pub pixels: [u32; 2],
    pub optics: Option<Optics>,
    pub pointing: Option<Equatorial>,
}

pub(crate) fn image_specs(reader: impl Read) -> Result<ImageSpecs, WcsError> {
    let header = Header::from_fits(reader)?;
    let pixels = image_dimensions(&header)?;
    let focal_length_mm = header.number("FOCALLEN").ok().filter(|value| *value > 0.0);
    let pixel_size_um = header.number("XPIXSZ").ok().filter(|value| *value > 0.0);
    let optics = focal_length_mm
        .zip(pixel_size_um)
        .map(|(focal_length_mm, pixel_size_um)| Optics {
            focal_length_mm,
            pixel_size_um,
        });
    let pointing = header
        .number("EQUINOX")
        .ok()
        .filter(|equinox| (*equinox - 2_000.0).abs() <= f64::EPSILON)
        .and_then(|_| header.number("RA").ok().zip(header.number("DEC").ok()))
        .filter(|(_, dec)| (-90.0..=90.0).contains(dec))
        .map(|(ra, dec)| Equatorial {
            ra: Angle::from_deg(ra).wrap_0_360(),
            dec: Angle::from_deg(dec),
            epoch: Epoch::J2000,
        });
    Ok(ImageSpecs {
        pixels,
        optics,
        pointing,
    })
}

fn image_dimensions(header: &Header) -> Result<[u32; 2], WcsError> {
    Ok([
        header.positive_dimension("NAXIS1")?,
        header.positive_dimension("NAXIS2")?,
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fits(cards: &[(&str, &str)]) -> Vec<u8> {
        let mut header = format!("{:<8}= {:<70}", "SIMPLE", "T").into_bytes();
        for (key, value) in cards {
            header.extend_from_slice(format!("{key:<8}= {value:<70}").as_bytes());
        }
        header.extend_from_slice(format!("{:<80}", "END").as_bytes());
        header
    }

    #[test]
    fn reads_optics_and_only_accepts_explicit_j2000_pointing() {
        let cards = [
            ("NAXIS1", "1800"),
            ("NAXIS2", "1200"),
            ("FOCALLEN", "500.0"),
            ("XPIXSZ", "3.76"),
            ("RA", "193.0"),
            ("DEC", "-23.5"),
        ];
        assert!(
            image_specs(fits(&cards).as_slice())
                .unwrap()
                .pointing
                .is_none()
        );
        let original = fits(&[cards.as_slice(), &[("EQUINOX", "2000.0")]].concat());
        let specs = image_specs(original.as_slice()).unwrap();
        assert_eq!(specs.pixels, [1800, 1200]);
        assert_eq!(
            specs.optics.unwrap(),
            Optics {
                focal_length_mm: 500.0,
                pixel_size_um: 3.76
            }
        );
        assert!((specs.pointing.unwrap().ra.deg() - 193.0).abs() < 1e-10);
    }

    #[test]
    fn calculates_the_geometric_center_and_does_not_use_crpix_as_the_center() {
        let header = fits(&[
            ("CTYPE1", "'RA---TAN'"),
            ("CTYPE2", "'DEC--TAN'"),
            ("CRVAL1", "359.999"),
            ("CRVAL2", "0.0"),
            ("CRPIX1", "1"),
            ("CRPIX2", "1"),
            ("CD1_1", "1D-3"),
            ("CD2_2", "1D-3"),
            ("NAXIS1", "9"),
            ("NAXIS2", "11"),
        ]);
        assert_eq!(dimensions(header.as_slice()).unwrap(), [9, 11]);
        let wcs = Wcs::from_fits(header.as_slice()).unwrap();
        let geometry = wcs.geometry(9, 11).unwrap();
        assert!((geometry.center.ra.deg() - 0.003).abs() < 1e-8);
        assert!((geometry.center.dec.deg() - 0.005).abs() < 1e-8);
        assert!((geometry.scale_arcsec_per_px[0] - 3.6).abs() < 1e-5);
        assert!((geometry.scale_arcsec_per_px[1] - 3.6).abs() < 1e-5);
        assert!(geometry.position_angle.wrap_pm180().deg().abs() < 1e-4);
        assert_eq!(geometry.parity, Parity::Positive);
    }

    #[test]
    fn supports_pc_matrix_and_sip_with_an_exact_axis_order() {
        let header = fits(&[
            ("CTYPE1", "'RA---TAN-SIP'"),
            ("CTYPE2", "'DEC--TAN-SIP'"),
            ("CRVAL1", "100"),
            ("CRVAL2", "0"),
            ("CRPIX1", "1"),
            ("CRPIX2", "1"),
            ("PC1_1", "1"),
            ("CDELT1", "-0.001"),
            ("CDELT2", "0.001"),
            ("A_ORDER", "2"),
            ("B_ORDER", "2"),
            ("A_2_0", "0.25"),
        ]);
        let wcs = Wcs::from_fits(header.as_slice()).unwrap();
        assert!((wcs.sky_at([3.0, 1.0]).unwrap().ra.deg() - 99.997).abs() < 1e-8);
        assert_eq!(wcs.geometry(7, 5).unwrap().parity, Parity::Negative);
    }

    #[test]
    fn astap_reports_no_solution_and_rejects_a_singular_matrix() {
        let failed = b"PLTSOLVD=F\r\nERROR=no stars\r\n";
        assert!(
            matches!(Wcs::from_astap_ini(failed.as_slice()), Err(WcsError::NotSolved(reason)) if reason == "no stars")
        );
        let singular = b"PLTSOLVD=T\nCRVAL1=2\nCRVAL2=3\nCRPIX1=1\nCRPIX2=1\nCD1_1=0.001\nCD1_2=0.001\nCD2_1=0.001\nCD2_2=0.001\n";
        assert!(matches!(
            Wcs::from_astap_ini(singular.as_slice()),
            Err(WcsError::Invalid("linear transform"))
        ));
    }

    #[test]
    fn astap_result_implies_tan_but_fits_requires_explicit_celestial_axes() {
        let astap =
            b"PLTSOLVD=T\nCRVAL1=2\nCRVAL2=3\nCRPIX1=1\nCRPIX2=1\nCD1_1=0.001\nCD2_2=0.001\n";
        assert!(Wcs::from_astap_ini(astap.as_slice()).is_ok());
        let fits = fits(&[
            ("CRVAL1", "2"),
            ("CRVAL2", "3"),
            ("CRPIX1", "1"),
            ("CRPIX2", "1"),
            ("CD1_1", "0.001"),
            ("CD2_2", "0.001"),
        ]);
        assert!(matches!(
            Wcs::from_fits(fits.as_slice()),
            Err(WcsError::Unsupported("projection or axis order"))
        ));
    }
}
