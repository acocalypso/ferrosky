// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Decode an image file below a configured root: FITS, XISF, TIFF and camera RAW.

use crate::FileBrowser;
use ferrosky_core::frame::{FramePool, RawFrame};
use ferrosky_core::meta::ImageMetadata;
use ferrosky_imageio::{
    Card, CardValue, fits_header_cards, read_fits_from, read_tiff_from, read_xisf_from,
};
use ferrosky_raw::RawDecoder;
use std::io::{self, BufReader};
use std::path::Path;

/// Largest image file that is decoded.
pub const MAX_IMAGE_FILE_BYTES: u64 = 768 * 1024 * 1024;

/// Extensions decoded through `LibRaw`.
const RAW_EXTENSIONS: &[&str] = &[
    "dng", "cr2", "cr3", "crw", "nef", "nrw", "arw", "raf", "orf", "rw2", "pef", "srw", "raw",
];

/// Whether `path` names a format that needs the optional `LibRaw` library.
#[must_use]
pub fn is_raw_path(path: &str) -> bool {
    extension(path).is_some_and(|ext| RAW_EXTENSIONS.contains(&ext.as_str()))
}

fn extension(path: &str) -> Option<String> {
    Path::new(path)
        .extension()
        .and_then(std::ffi::OsStr::to_str)
        .map(str::to_ascii_lowercase)
}

impl FileBrowser {
    /// Decode the image at `root`/`path` into a frame and FITS-compatible header cards.
    ///
    /// The format comes from the file extension: FITS (`fit`, `fits`, `fts`, `fz`), `xisf`,
    /// TIFF, and RAW (see [`is_raw_path`]). RAW files need `raw`, otherwise the result is an
    /// [`io::ErrorKind::Unsupported`] error. The path is confined exactly like
    /// [`FileBrowser::read`]. This blocks; call it from `spawn_blocking`.
    pub fn open_image(
        &self,
        root: &str,
        path: &str,
        raw: Option<&RawDecoder>,
    ) -> io::Result<(RawFrame, Vec<Card>)> {
        let extension = extension(path);
        let extension = extension.as_deref().unwrap_or_default();
        let file = self.read(root, path)?;
        if file.metadata()?.len() > MAX_IMAGE_FILE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unsupported image size",
            ));
        }
        let reader = BufReader::new(file);
        let pool = FramePool::new(0);
        match extension {
            "fit" | "fits" | "fts" | "fz" => read_fits_from(reader, &pool),
            "xisf" => read_xisf_from(reader, &pool),
            "tif" | "tiff" => read_tiff_from(reader, &pool).map(|frame| {
                let header = fits_header_cards(&frame, &ImageMetadata::default());
                (frame, header)
            }),
            ext if RAW_EXTENSIONS.contains(&ext) => {
                let decoder = raw.ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::Unsupported,
                        "LibRaw is not configured (files.raw_library)",
                    )
                })?;
                read_raw(decoder, reader, &pool)
            }
            _ => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "unsupported image extension",
            )),
        }
    }
}

fn read_raw(
    decoder: &RawDecoder,
    reader: impl io::Read,
    pool: &FramePool,
) -> io::Result<(RawFrame, Vec<Card>)> {
    let decoded = decoder.decode(reader, pool)?;
    let mut metadata = ImageMetadata::default();
    let name = format!("{} {}", decoded.camera_make, decoded.camera_model);
    metadata.camera.name = Some(name.trim().to_owned()).filter(|name| !name.is_empty());
    metadata.camera.sensor_type = Some(decoded.frame.sensor_type);
    metadata.camera.bayer_offset = Some(decoded.frame.bayer_offset);
    #[allow(clippy::cast_possible_truncation)]
    {
        // ISO is the closest analogue of gain for a DSLR.
        metadata.camera.gain = decoded.iso_speed.map(|iso| iso.round() as i32);
    }
    metadata.image.exposure_s = decoded.frame.exposure_duration.as_secs_f64();
    metadata.telescope.focal_length_mm = decoded.focal_length_mm.map(f64::from);
    let mut cards = fits_header_cards(&decoded.frame, &metadata);
    let mut push = |key: &str, value: CardValue, comment: &str| {
        cards.push(Card {
            key: key.to_owned(),
            value,
            comment: comment.to_owned(),
        });
    };
    if let Some(iso) = decoded.iso_speed {
        push("ISOSPEED", CardValue::Float(f64::from(iso)), "ISO speed");
    }
    if let Some(black) = decoded.black_level {
        push(
            "BLKLEVEL",
            CardValue::Int(i64::from(black)),
            "[ADU] Black level",
        );
    }
    push(
        "WHTLEVEL",
        CardValue::Int(i64::from(decoded.white_level)),
        "[ADU] Saturation level",
    );
    let geometry = decoded.geometry;
    for (key, value, comment) in [
        ("RAWWIDTH", geometry.raw_width, "Full readout width"),
        ("RAWHEIGH", geometry.raw_height, "Full readout height"),
        ("VISLEFT", geometry.left_margin, "Visible area left offset"),
        ("VISTOP", geometry.top_margin, "Visible area top offset"),
    ] {
        push(key, CardValue::Int(i64::from(value)), comment);
    }
    Ok((decoded.frame, cards))
}
