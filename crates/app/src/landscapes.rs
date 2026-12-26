// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! A pack is a 4 by 3 order-zero `HEALPix` sheet in local azimuth and altitude.
use super::{CoreHandle, Preemption, failed};
use crate::jobs::{JobError, JobOutcome, JobSnapshot, ResourceId};
use ferrosky_astrometry::coords_atlas::EquatorialFrame;
use ferrosky_core::error::ErrorKind;
use ferrosky_hips::{Config, Tile};
use image::{ImageFormat, RgbaImage};
use std::{
    fs,
    io::{self, Cursor},
    path::PathBuf,
};
const SIDE: u32 = 256;
fn valid(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'-' | b'_'))
}
fn decode(bytes: &[u8]) -> io::Result<RgbaImage> {
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(2048);
    reader.limits(limits);
    let img = reader.decode().map_err(io::Error::other)?;
    if !img.color().has_alpha() {
        return Err(io::Error::other("Expected transparent PNG sky"));
    }
    Ok(img.into_rgba8())
}
fn encode(img: &RgbaImage) -> io::Result<Vec<u8>> {
    let mut data = Cursor::new(Vec::new());
    img.write_to(&mut data, ImageFormat::Png)
        .map_err(io::Error::other)?;
    Ok(data.into_inner())
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // Clamped normalized pixel coordinates.
fn convert(bytes: &[u8], mut progress: impl FnMut(u32) -> bool) -> io::Result<Option<Vec<u8>>> {
    let src = decode(bytes)?;
    let (w, h) = src.dimensions();
    if w != h * 2 || !src.pixels().any(|p| p[3] < 128) || !src.pixels().any(|p| p[3] >= 128) {
        return Err(io::Error::other(
            "Use a 2:1 panorama with transparent sky and opaque ground",
        ));
    }
    let survey = Config::new("local", "local", 0)
        .validate()
        .expect("fixed geometry");
    let mut sheet = RgbaImage::new(4 * SIDE, 3 * SIDE);
    let uv = |x| (f64::from(x) + 0.5) / f64::from(SIDE);
    for index in 0..12u32 {
        if !progress(index) {
            return Ok(None);
        }
        let tile = Tile::new(0, index.into()).expect("base cell");
        for y in 0..SIDE {
            for x in 0..SIDE {
                let p = survey
                    .direction(tile, uv(x), uv(y), EquatorialFrame::Icrs)
                    .expect("base cell");
                let col = ((-p.ra_deg).rem_euclid(360.) / 360. * f64::from(w)) as u32 % w;
                let row = (((90. - p.dec_deg) / 180. * f64::from(h)) as u32).min(h - 1);
                sheet.put_pixel(
                    index % 4 * SIDE + x,
                    index / 4 * SIDE + y,
                    *src.get_pixel(col, row),
                );
            }
        }
    }
    encode(&sheet).map(Some)
}
impl CoreHandle {
    fn landscape_root(&self) -> PathBuf {
        self.0.survey_root.with_file_name("landscapes")
    }
    /// List local pack identifiers.
    /// # Errors
    /// The pack directory could not be enumerated.
    pub async fn landscapes(&self) -> io::Result<Vec<String>> {
        let root = self.landscape_root();
        tokio::task::spawn_blocking(move || {
            let mut names = vec![String::from("touchnstars")];
            if root.try_exists()? {
                for entry in fs::read_dir(root)? {
                    let file = entry?;
                    if file.file_type()?.is_file()
                        && let Some(id) = file
                            .file_name()
                            .to_str()
                            .and_then(|n| n.strip_suffix(".png"))
                            .filter(|id| valid(id))
                    {
                        names.push(id.to_owned());
                    }
                }
            }
            names.sort();
            names.dedup();
            Ok(names)
        })
        .await
        .map_err(io::Error::other)?
    }
    /// Read an order-zero tile or the whole local landscape sheet.
    /// # Errors
    /// The given pack is unavailable or malformed.
    pub async fn landscape(&self, id: String, tile: Option<u8>) -> io::Result<Vec<u8>> {
        let root = self.landscape_root();
        tokio::task::spawn_blocking(move || {
            if !valid(&id) || tile.is_some_and(|i| i >= 12) {
                return Err(io::Error::other("Unknown landscape"));
            }
            let bytes = if id == "touchnstars" {
                include_bytes!("../assets/touchnstars.png").to_vec()
            } else {
                let path = root.join(format!("{id}.png"));
                let meta = path.symlink_metadata()?;
                if !meta.is_file() || meta.len() > 8 * 1024 * 1024 {
                    return Err(io::Error::other("Invalid landscape file"));
                }
                fs::read(path)?
            };
            let img = decode(&bytes)?;
            if img.dimensions() != (SIDE * 4, SIDE * 3) {
                return Err(io::Error::other("Invalid landscape dimensions"));
            }
            if let Some(i) = tile {
                let i = u32::from(i);
                encode(
                    &image::imageops::crop_imm(&img, i % 4 * SIDE, i / 4 * SIDE, SIDE, SIDE)
                        .to_image(),
                )
            } else {
                encode(&img)
            }
        })
        .await
        .map_err(io::Error::other)?
    }
    /// Install the custom pack, leaving the last complete generation available during conversion.
    /// # Errors
    /// The daemon cannot start a job or another installation is running.
    pub fn install_landscape(&self, bytes: Vec<u8>) -> Result<JobSnapshot, JobError> {
        self.run_job(
            "landscapes.custom",
            vec![ResourceId("landscapes.custom")],
            Preemption::Never,
            move |core, ctx| async move {
                let root = core.landscape_root();
                let error = |e: io::Error| failed(ErrorKind::Io, e.to_string());
                tokio::task::spawn_blocking(move || {
                    let Some(sheet) = convert(&bytes, |i| {
                        ctx.progress(Some(f64::from(i) / 12.), Some("HEALPix"));
                        !ctx.token.is_cancelled()
                    })
                    .map_err(error)?
                    else {
                        return Err(JobOutcome::Cancelled);
                    };
                    fs::create_dir_all(&root).map_err(error)?;
                    let part = root.join(format!("{}.part", uuid::Uuid::now_v7()));
                    let result = (|| {
                        use io::Write;
                        let mut file = fs::File::create_new(&part).map_err(error)?;
                        file.write_all(&sheet).map_err(error)?;
                        file.sync_all().map_err(error)?;
                        drop(file);
                        if ctx.token.is_cancelled() {
                            return Err(JobOutcome::Cancelled);
                        }
                        fs::rename(&part, root.join("custom.png")).map_err(error)?;
                        ctx.progress(Some(1.), Some("HEALPix"));
                        Ok(serde_json::json!({"id":"custom"}))
                    })();
                    if result.is_err() {
                        let _ = fs::remove_file(part);
                    }
                    result
                })
                .await
                .map_err(|e| error(io::Error::other(e)))?
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn panorama_conversion() {
        assert!(!valid("../custom") && !valid("C:") && valid("hill-42"));
        assert!(convert(&[], |_| true).is_err());
        let mut img = RgbaImage::new(64, 32);
        assert!(convert(&encode(&img).unwrap(), |_| true).is_err());
        for (x, y, p) in img.enumerate_pixels_mut() {
            if y >= 16 {
                *p = image::Rgba([u8::try_from(x).unwrap(), 42, 0, 255]);
            }
        }
        let data = encode(&img).unwrap();
        assert!(convert(&data, |i| i < 1).unwrap().is_none());
        let sheet = decode(&convert(&data, |_| true).unwrap().unwrap()).unwrap();
        assert_eq!(sheet.dimensions(), (1024, 768));
        assert_eq!(sheet.get_pixel(128, 128)[3], 0);
        assert_eq!(sheet.get_pixel(128, 640)[3], 255);
    }
}
