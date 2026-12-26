// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Imaging/FitsWriter.cs

//! Minimal FITS writer for 16-bit images: a primary HDU followed by IMAGE extensions, each with
//! its own keywords (`BZERO` 32768, so unsigned 16-bit pixels round-trip exactly). Keyword values
//! are written as given: numbers and logicals as they are, strings quoted with [`quote`].

use std::io::{self, Write};

use crate::core::guide_frame::GuideFrame;

/// FITS block size in bytes.
pub const BLOCK_SIZE: usize = 2880;
const CARD_SIZE: usize = 80;

/// One HDU to write: a frame and its extra keywords (key, already formatted value).
#[derive(Debug, Clone)]
pub struct FitsHdu<'a> {
    /// The image.
    pub frame: &'a GuideFrame,
    /// Extra keywords in write order.
    pub keywords: Vec<(String, String)>,
}

/// Writes frames as a multi-HDU 16-bit FITS file (primary + IMAGE extensions) with extra keywords
/// per HDU.
pub fn write<W: Write>(stream: &mut W, hdus: &[FitsHdu<'_>]) -> io::Result<()> {
    for (h, hdu) in hdus.iter().enumerate() {
        write_hdu(
            stream,
            hdu.frame.width,
            hdu.frame.height,
            &hdu.frame.pixels,
            hdu.keywords.iter().map(|(k, v)| (k.as_str(), v.as_str())),
            h == 0,
        )?;
    }
    Ok(())
}

/// Writes one 16-bit image HDU at the current position of `stream`: the primary HDU when
/// `primary`, else an IMAGE extension. Returns the length of its header (the data follows it) and
/// of the whole HDU.
#[allow(
    clippy::cast_sign_loss,
    reason = "width and height are validated non-negative first"
)]
pub fn write_hdu<'a, W: Write>(
    stream: &mut W,
    width: i32,
    height: i32,
    pixels: &[u16],
    keywords: impl IntoIterator<Item = (&'a str, &'a str)>,
    primary: bool,
) -> io::Result<(usize, u64)> {
    let bad = |m: &str| io::Error::new(io::ErrorKind::InvalidInput, m.to_string());
    if width < 0 || height < 0 {
        return Err(bad("negative image size"));
    }
    let n = width
        .checked_mul(height)
        .ok_or_else(|| bad("image too large"))? as usize;
    if pixels.len() < n {
        return Err(bad("pixel buffer smaller than the image"));
    }

    let mut cards: Vec<String> = vec![
        if primary {
            card("SIMPLE", "T")
        } else {
            card("XTENSION", "'IMAGE   '")
        },
        card("BITPIX", "16"),
        card("NAXIS", "2"),
        card("NAXIS1", &width.to_string()),
        card("NAXIS2", &height.to_string()),
    ];
    cards.push(if primary {
        card("EXTEND", "T")
    } else {
        card("PCOUNT", "0")
    });
    if !primary {
        cards.push(card("GCOUNT", "1"));
    }
    cards.push(card("BZERO", "32768"));
    cards.push(card("BSCALE", "1"));
    for (k, v) in keywords {
        cards.push(card(k, v));
    }
    cards.push(format!("{:<width$}", "END", width = CARD_SIZE));

    let mut header = cards.concat();
    let header_len = padded(header.len());
    while header.len() < header_len {
        header.push(' ');
    }
    stream.write_all(header.as_bytes())?;

    let mut buf = vec![0u8; padded(n * 2)];
    for (i, p) in pixels[..n].iter().enumerate() {
        let v = (i32::from(*p) - 32768) as i16;
        buf[i * 2..i * 2 + 2].copy_from_slice(&v.to_be_bytes());
    }
    stream.write_all(&buf)?;
    Ok((header.len(), header.len() as u64 + buf.len() as u64))
}

/// Bytes an HDU of this size with `keywords` extra keywords takes at most (header and padded
/// data).
#[must_use]
pub fn hdu_size(width: i32, height: i32, keywords: i32) -> u64 {
    let block = BLOCK_SIZE as u64;
    let cards = u64::try_from(10 + i64::from(keywords)).unwrap_or(0);
    let header = (cards * CARD_SIZE as u64).div_ceil(block) * block;
    let data = u64::try_from(i64::from(width) * i64::from(height) * 2).unwrap_or(0);
    header + data.div_ceil(block) * block
}

/// A FITS string value: quoted, inner quotes doubled, at most 68 characters, ASCII only.
#[must_use]
pub fn quote(text: &str) -> String {
    let mut sb = String::new();
    for c in text.chars() {
        let s = if c == '\'' {
            "''".to_string()
        } else if (' '..='~').contains(&c) {
            c.to_string()
        } else {
            "?".to_string()
        };
        if sb.chars().count() + s.chars().count() > 66 {
            break;
        }
        sb.push_str(&s);
    }
    format!("'{sb:<8}'")
}

/// A FITS number value (invariant culture, round-trip precision as .NET `"R"`).
#[must_use]
pub fn number(value: f64) -> String {
    if !value.is_finite() {
        return "0".to_string();
    }
    // Shortest round-trip digits and exponent, then the .NET layout: scientific notation
    // (`1E-05`, `1E+17`) for decimal exponents below -4 or from 17 on, else plain decimal
    // (checked against .NET 8/9 `double.ToString("R")`: 0.0001 → `0.0001`, 1E-05,
    // 1E+16 → `10000000000000000`, 1E+17 → `1E+17`).
    let e = format!("{value:e}");
    let (mant, exp) = e.split_once('e').unwrap_or((e.as_str(), "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    if !(-4..17).contains(&exp) || value == 0.0 {
        if value == 0.0 {
            return format!("{value}");
        }
        let sign = if exp < 0 { '-' } else { '+' };
        return format!("{mant}E{sign}{:02}", exp.abs());
    }
    format!("{value}")
}

/// A FITS logical value.
#[must_use]
pub fn logical(value: bool) -> String {
    if value { "T" } else { "F" }.to_string()
}

fn padded(length: usize) -> usize {
    length.div_ceil(BLOCK_SIZE) * BLOCK_SIZE
}

fn card(key: &str, value: &str) -> String {
    let key: String = key.chars().take(8).collect();
    let c = if value.starts_with('\'') {
        format!("{key:<8}= {value}")
    } else {
        format!("{key:<8}= {value:>20}")
    };
    if c.chars().count() > CARD_SIZE {
        c.chars().take(CARD_SIZE).collect()
    } else {
        format!("{c:<CARD_SIZE$}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn number_formats_like_dotnet_r() {
        assert_eq!(number(1.5), "1.5");
        assert_eq!(number(100.0), "100");
        assert_eq!(number(0.0001), "0.0001");
        assert_eq!(number(0.00001), "1E-05");
        assert_eq!(number(1.5e-7), "1.5E-07");
        assert_eq!(number(9.9e-5), "9.9E-05");
        assert_eq!(number(1e15), "1000000000000000");
        assert_eq!(number(1e16), "10000000000000000");
        assert_eq!(number(1e17), "1E+17");
        assert_eq!(number(1.23e17), "1.23E+17");
        assert_eq!(number(123_456_789_012_345.0), "123456789012345");
        assert_eq!(number(f64::NAN), "0");
        assert_eq!(number(-2.25), "-2.25");
    }

    #[test]
    fn quote_and_cards() {
        assert_eq!(quote("it's"), "'it''s   '");
        assert_eq!(quote("é"), "'?       '");
        assert_eq!(card("SIMPLE", "T").len(), 80);
        assert_eq!(&card("OBJECT", "'x       '")[..12], "OBJECT  = 'x");
    }

    #[test]
    fn writes_padded_hdus() {
        let mut f = GuideFrame::new(3, 2);
        f.pixels[0] = 0;
        f.pixels[1] = 65535;
        let mut out = Vec::new();
        let hdus = [
            FitsHdu {
                frame: &f,
                keywords: vec![("EXPTIME".into(), number(1.5))],
            },
            FitsHdu {
                frame: &f,
                keywords: vec![],
            },
        ];
        write(&mut out, &hdus).unwrap();
        assert_eq!(out.len(), 4 * BLOCK_SIZE);
        assert!(out.starts_with(b"SIMPLE  ="));
        assert_eq!(&out[2 * BLOCK_SIZE..2 * BLOCK_SIZE + 9], b"XTENSION=");
        // first data pixel: 0 - 32768 = i16::MIN big endian
        assert_eq!(&out[BLOCK_SIZE..BLOCK_SIZE + 2], &[0x80, 0x00]);
        assert_eq!(&out[BLOCK_SIZE + 2..BLOCK_SIZE + 4], &[0x7f, 0xff]);
        assert_eq!(hdu_size(3, 2, 1), 2 * BLOCK_SIZE as u64);
    }
}
