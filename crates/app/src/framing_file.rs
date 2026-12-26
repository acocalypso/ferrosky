// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Take the framing over from a picture: where it points, how it is turned and what it covers.
//! The coordinates come from its header, or a plate solver finds them.

// Split-out part of `core.rs`: it shares the parent module's imports and private helpers.
use super::observatory_jobs::{
    coordinates, metadata_from_cards, provider, solve_options, to_value,
};
#[allow(clippy::wildcard_imports)]
use super::*;
use ferrosky_core::frame::{FramePool, RawFrame};
use ferrosky_core::meta::ImageMetadata;
use ferrosky_imageio::{Card, CardValue, fits, read_xisf_from};
use ferrosky_platesolve::{Geometry, header_geometry};
use ferrosky_proto::framing::FileFraming;
use std::fs::File;
use std::io::{self, BufReader, Read, Seek};
use tokio::sync::OwnedSemaphorePermit;

/// Job kind of [`CoreHandle::framing_file_job`].
pub const FRAMING_FILE_JOB: &str = "framing.file";
/// A header that claims a wider picture is wrong; the picture is solved instead.
const MAX_FIELD_DEG: f64 = 90.0;

/// Where the picture is.
#[derive(Debug)]
pub enum FramingSource {
    /// A file below a configured root.
    Root {
        /// Alias of the root.
        root: String,
        /// Relative path.
        path: String,
    },
    /// An uploaded picture in a temporary file without a name, which is gone once it is closed.
    Upload(File),
}

/// What a file says about its framing.
struct Picture {
    cards: Vec<Card>,
    size: [u32; 2],
    /// Rows are stored from the top of the picture to its bottom.
    top_down: bool,
    content: Content,
}

enum Content {
    /// The header has valid coordinates; no pixel was read.
    Known(Geometry),
    Frame(RawFrame),
}

impl CoreHandle {
    /// The right to upload a picture for the framing, or `None` while another upload runs.
    #[must_use]
    pub fn framing_upload_permit(&self) -> Option<OwnedSemaphorePermit> {
        self.0.framing_uploads.clone().try_acquire_owned().ok()
    }

    /// An empty temporary file for one uploaded picture. It has no name and disappears with its
    /// handle, also when the daemon crashes. Call from a blocking task.
    ///
    /// # Errors
    /// The data folder is not writable.
    pub fn framing_upload(&self) -> io::Result<File> {
        tempfile::tempfile_in(&self.0.paths.data)
    }

    /// Read the framing of a picture from its header, or plate solve it. The result is a
    /// [`FileFraming`].
    ///
    /// # Errors
    /// Another solve is running.
    pub fn framing_file_job(&self, source: FramingSource) -> Result<JobSnapshot, JobError> {
        self.run_job(
            FRAMING_FILE_JOB,
            vec![ResourceId("platesolve")],
            Preemption::Never,
            move |core, ctx| async move {
                ctx.progress(None, Some("Reading the picture"));
                let load = core.clone();
                // The upload closes, and with that disappears, at the end of this task.
                let picture = tokio::task::spawn_blocking(move || {
                    let file = match source {
                        FramingSource::Root { root, path } => load
                            .files()
                            .read(&root, &path)
                            .map_err(|error| unreadable(&error))?,
                        FramingSource::Upload(file) => file,
                    };
                    read(file)
                })
                .await
                .map_err(|error| failed(ErrorKind::Internal, error.to_string()))??;
                if ctx.token.is_cancelled() {
                    return Err(JobOutcome::Cancelled);
                }
                let (geometry, solver) = match picture.content {
                    Content::Known(geometry) => (geometry, None),
                    Content::Frame(frame) => {
                        ctx.progress(None, Some("Plate solving the picture"));
                        let (geometry, solver) =
                            core.solve_picture(frame, &picture.cards, &ctx).await?;
                        (geometry, Some(solver))
                    }
                };
                to_value(&framing(
                    &geometry,
                    picture.size,
                    picture.top_down,
                    solver,
                    &picture.cards,
                ))
            },
        )
    }

    async fn solve_picture(
        &self,
        frame: RawFrame,
        cards: &[Card],
        ctx: &JobCtx,
    ) -> Result<(Geometry, PlateSolver), JobOutcome> {
        let metadata = Arc::new(metadata_from_cards(cards));
        let options = solve_options(&metadata, frame.height);
        let job = (ctx.id, &ctx.token);
        let hinted = options.hint.is_some() || options.scale.is_some();
        let mut result = self
            .solve_frame_with_options(frame.clone(), metadata, None, &options, job)
            .await;
        // A stacked picture may be scaled or cropped, so the values of its header can mislead.
        if hinted
            && matches!(&result, Err(PlateSolveError::Solve(error))
                if matches!(error.root(), SolveError::NoSolution(_)))
        {
            ctx.progress(None, Some("Plate solving without the values of the header"));
            let metadata = Arc::new(ImageMetadata::default());
            let options = solve_options(&metadata, frame.height);
            result = self
                .solve_frame_with_options(frame, metadata, None, &options, job)
                .await;
        }
        match result {
            Ok(solution) => Ok((solution.geometry, provider(solution.backend))),
            Err(error) => {
                let cause = match &error {
                    PlateSolveError::Solve(error) => Some(error.root()),
                    _ => None,
                };
                let missing = matches!(error, PlateSolveError::Disabled);
                let unmatched = matches!(
                    cause,
                    Some(SolveError::NoSolution(_) | SolveError::Timeout | SolveError::Requires(_))
                );
                let outcome = error.into_job_outcome();
                Err(if missing {
                    outcome.with_reason("framing-file-no-solver", [])
                } else if unmatched {
                    outcome.with_reason("framing-file-no-match", [])
                } else {
                    outcome.with_reason("framing-file-solver-failed", [])
                })
            }
        }
    }
}

fn unreadable(error: &io::Error) -> JobOutcome {
    match error.kind() {
        io::ErrorKind::NotFound => {
            failed(ErrorKind::NotFound, "file not found").with_reason("file-not-found", [])
        }
        io::ErrorKind::FileTooLarge => too_large(),
        _ => failed(
            ErrorKind::InvalidArgument,
            format!("the picture cannot be read: {error}"),
        )
        .with_reason("framing-file-unreadable", []),
    }
}

fn too_large() -> JobOutcome {
    failed(ErrorKind::InvalidArgument, "the picture is too large")
        .with_reason("framing-file-too-large", [])
}

/// The first bytes decide about the format, not the name. Blocks.
fn read(mut file: File) -> Result<Picture, JobOutcome> {
    let io = |error: io::Error| unreadable(&error);
    if file.metadata().map_err(io)?.len() > ferrosky_files::MAX_IMAGE_FILE_BYTES {
        return Err(too_large());
    }
    let mut magic = Vec::new();
    file.rewind().map_err(io)?;
    (&file).take(9).read_to_end(&mut magic).map_err(io)?;
    file.rewind().map_err(io)?;
    let pool = FramePool::new(0);
    if magic.starts_with(b"XISF0100") {
        // The convention for coordinates in XISF headers differs between programs: solve them.
        let (frame, cards) = read_xisf_from(BufReader::new(file), &pool).map_err(io)?;
        return Ok(Picture {
            size: [frame.width, frame.height],
            top_down: true,
            cards,
            content: Content::Frame(frame),
        });
    }
    if magic != b"SIMPLE  =" {
        return Err(
            failed(ErrorKind::InvalidArgument, "the file is not a FITS picture")
                .with_reason("framing-file-not-fits", []),
        );
    }
    let known = header_geometry(BufReader::new(&file))
        .ok()
        .filter(|(geometry, size)| {
            let field = field_degrees(geometry, *size);
            field
                .iter()
                .all(|side| (0.0..=MAX_FIELD_DEG).contains(side))
        });
    file.rewind().map_err(io)?;
    if let Some((geometry, size)) = known {
        let cards = fits::reader::read_header(&mut BufReader::new(file)).map_err(io)?;
        return Ok(Picture {
            size,
            top_down: top_down(&cards),
            cards,
            content: Content::Known(geometry),
        });
    }
    let (frame, cards) = fits::read_any_fits_from(BufReader::new(file), &pool).map_err(io)?;
    Ok(Picture {
        size: [frame.width, frame.height],
        top_down: top_down(&cards),
        cards,
        content: Content::Frame(frame),
    })
}

fn text<'a>(cards: &'a [Card], key: &str) -> Option<&'a str> {
    cards.iter().find_map(|card| match &card.value {
        CardValue::Str(text) if card.key == key => Some(text.trim()),
        _ => None,
    })
}

/// FITS stores the bottom row first unless the file says otherwise. Capture programs (this one,
/// N.I.N.A. and others) say so.
fn top_down(cards: &[Card]) -> bool {
    text(cards, "ROWORDER").is_some_and(|order| order.eq_ignore_ascii_case("TOP-DOWN"))
}

fn field_degrees(geometry: &Geometry, size: [u32; 2]) -> [f64; 2] {
    [0, 1].map(|axis| geometry.scale_arcsec_per_px[axis] * f64::from(size[axis]) / 3600.0)
}

/// Position angles in Ferrosky are those a solver finds for a frame of the camera, whose rows
/// run from top to bottom: the direction of rising rows, east of north. It does not depend on
/// whether the picture is mirrored. In a file with the bottom row first the rows run the other
/// way, so the same camera is turned by 180 degrees.
fn framing(
    geometry: &Geometry,
    size: [u32; 2],
    top_down: bool,
    solver: Option<PlateSolver>,
    cards: &[Card],
) -> FileFraming {
    let [width_deg, height_deg] = field_degrees(geometry, size);
    let turn = if top_down { 0.0 } else { 180.0 };
    let name: String = text(cards, "OBJECT")
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control())
        .take(80)
        .collect();
    FileFraming {
        center: coordinates(geometry.center),
        position_angle_deg: (geometry.position_angle.deg() + turn).rem_euclid(360.0),
        width_deg,
        height_deg,
        object_name: Some(name.trim().to_owned()).filter(|name| !name.is_empty()),
        solver,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt::Write as _;
    use std::io::Write as _;

    /// A header with a picture of 1200 x 800 pixels of 6 arcseconds. `turn` is the direction of
    /// rising rows east of north, `mirrored` flips the columns.
    fn wcs(ra: f64, dec: f64, turn: f64, mirrored: bool, extra: &[(&str, &str)]) -> Vec<u8> {
        let scale = 6.0 / 3600.0;
        let (sin, cos) = turn.to_radians().sin_cos();
        // Rows rise towards (sin, cos) in (east, north); columns are at a right angle to them,
        // to the west in a picture as the eye sees the sky with the bottom row first.
        let side = if mirrored { 1.0 } else { -1.0 };
        let cards = [
            ("SIMPLE", "T".to_owned()),
            ("BITPIX", "-32".to_owned()),
            ("NAXIS", "2".to_owned()),
            ("NAXIS1", "1200".to_owned()),
            ("NAXIS2", "800".to_owned()),
            ("CTYPE1", "'RA---TAN'".to_owned()),
            ("CTYPE2", "'DEC--TAN'".to_owned()),
            ("CRVAL1", ra.to_string()),
            ("CRVAL2", dec.to_string()),
            ("CRPIX1", "600.5".to_owned()),
            ("CRPIX2", "400.5".to_owned()),
            ("CD1_1", (side * cos * scale).to_string()),
            ("CD2_1", (-side * sin * scale).to_string()),
            ("CD1_2", (sin * scale).to_string()),
            ("CD2_2", (cos * scale).to_string()),
        ];
        let mut lines: Vec<String> = cards
            .iter()
            .map(|(key, value)| format!("{key:<8}= {value:>20}"))
            .collect();
        lines.extend(
            extra
                .iter()
                .map(|(key, value)| format!("{key:<8}= {value}")),
        );
        lines.push("END".into());
        let mut data = String::new();
        for line in lines {
            write!(data, "{line:<80}").unwrap();
        }
        let blocks = data.len().div_ceil(2880);
        format!("{data:<width$}", width = blocks * 2880).into_bytes()
    }

    fn file(data: &[u8]) -> File {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(data).unwrap();
        file
    }

    fn known(data: &[u8]) -> FileFraming {
        let picture = read(file(data)).map_err(|_| "a header").unwrap();
        let Content::Known(geometry) = picture.content else {
            panic!("the header has coordinates")
        };
        framing(
            &geometry,
            picture.size,
            picture.top_down,
            None,
            &picture.cards,
        )
    }

    fn reason(data: &[u8]) -> String {
        match read(file(data)).map(|_| ()).unwrap_err() {
            JobOutcome::Failed { extra, .. } => {
                extra[crate::jobs::REASON_KEY].as_str().unwrap().to_owned()
            }
            other => panic!("{other:?}"),
        }
    }

    /// Corner of a frame as unit vector: `right` and `up` in half sides.
    fn corner(frame: &FileFraming, right: f64, up: f64) -> [f64; 3] {
        let (ra, dec) = (
            frame.center.ra_deg.to_radians(),
            frame.center.dec_deg.to_radians(),
        );
        let (sin, cos) = frame.position_angle_deg.to_radians().sin_cos();
        let y = up * (frame.height_deg / 2.0).to_radians();
        let x = right * (frame.width_deg / 2.0).to_radians();
        let (east, north) = (y * sin + x * cos, y * cos - x * sin);
        let axis_east = [-ra.sin(), ra.cos(), 0.0];
        let axis_north = [-dec.sin() * ra.cos(), -dec.sin() * ra.sin(), dec.cos()];
        let axis = [dec.cos() * ra.cos(), dec.cos() * ra.sin(), dec.sin()];
        let v: [f64; 3] =
            std::array::from_fn(|i| axis[i] + east * axis_east[i] + north * axis_north[i]);
        let length = v.iter().map(|x| x * x).sum::<f64>().sqrt();
        v.map(|x| x / length)
    }

    #[test]
    fn the_frame_covers_the_corners_of_the_picture() {
        for (ra, dec) in [
            (83.8, -5.4),
            (0.0, 41.0),
            (359.9, 12.0),
            (30.0, 89.8),
            (200.0, -89.9),
        ] {
            for turn in [0.0, 35.0, 90.0, 200.0, 311.0] {
                for mirrored in [false, true] {
                    for order in ["'TOP-DOWN'", "'BOTTOM-UP'"] {
                        let data = wcs(ra, dec, turn, mirrored, &[("ROWORDER", order)]);
                        let frame = known(&data);
                        let label = format!("{ra} {dec} {turn} {mirrored} {order}");
                        let expected = if order == "'TOP-DOWN'" {
                            turn
                        } else {
                            (turn + 180.0) % 360.0
                        };
                        let off = (frame.position_angle_deg - expected + 180.0).rem_euclid(360.0);
                        assert!((off - 180.0).abs() < 0.01, "{label}: {frame:?}");
                        assert!((frame.width_deg - 2.0).abs() < 1e-3, "{label}: {frame:?}");
                        assert!((frame.height_deg - 4.0 / 3.0).abs() < 1e-3, "{label}");
                        let solver = ferrosky_platesolve::Wcs::from_fits(data.as_slice()).unwrap();
                        for (x, y) in [(0.5, 0.5), (1200.5, 0.5), (0.5, 800.5), (1200.5, 800.5)] {
                            let sky = solver.sky_at([x, y]).unwrap();
                            let (sin_ra, cos_ra) = sky.ra.rad().sin_cos();
                            let (sin_dec, cos_dec) = sky.dec.rad().sin_cos();
                            let sky = [cos_dec * cos_ra, cos_dec * sin_ra, sin_dec];
                            let near = [(1., 1.), (1., -1.), (-1., 1.), (-1., -1.)]
                                .map(|(right, up)| {
                                    let corner = corner(&frame, right, up);
                                    (0..3).map(|i| (corner[i] - sky[i]).powi(2)).sum::<f64>()
                                })
                                .into_iter()
                                .fold(f64::INFINITY, f64::min)
                                .sqrt();
                            // Two pixels of 1200.
                            assert!(near.to_degrees() < 0.0034, "{label}: {near}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_reference_pixel_outside_the_middle_near_the_pole() {
        // CRPIX in a corner: the middle is a degree away, where north points elsewhere.
        let data = wcs(10.0, 89.0, 20.0, false, &[]);
        let text = String::from_utf8(data).unwrap();
        let moved = text.replace("               600.5", "                 0.5");
        let frame = known(moved.as_bytes());
        assert!((frame.center.ra_deg - 10.0).abs() > 10.0, "{frame:?}");
        let turned = frame.position_angle_deg - 200.0;
        assert!(turned.abs() > 5.0, "{frame:?}");
    }

    #[test]
    fn the_name_of_the_object_comes_along() {
        let long = format!("'{}'", "x".repeat(60));
        for (value, name) in [
            ("'M 42    '", Some("M 42".to_owned())),
            ("'        '", None),
            (&long, Some("x".repeat(60))),
        ] {
            let frame = known(&wcs(1.0, 2.0, 0.0, false, &[("OBJECT", value)]));
            assert_eq!(frame.object_name, name);
            assert!(frame.solver.is_none());
        }
    }

    #[test]
    fn other_files_give_a_stable_reason() {
        assert_eq!(reason(b""), "framing-file-not-fits");
        assert_eq!(reason(b"\x89PNG\r\n\x1a\n rest"), "framing-file-not-fits");
        assert_eq!(reason(b"SIMPLE  = T"), "framing-file-unreadable");
        assert_eq!(reason(b"XISF0100 nothing"), "framing-file-unreadable");
        let plain = |height: &str| {
            let data = wcs(1.0, 2.0, 0.0, false, &[]);
            String::from_utf8(data)
                .unwrap()
                .replace("'RA---TAN'", "'LINEAR'  ")
                .replace(
                    "NAXIS2  =                  800",
                    &format!("NAXIS2  = {height:>20}"),
                )
        };
        // No coordinates, so the pixels are needed, and they are missing or too many.
        assert_eq!(reason(plain("800").as_bytes()), "framing-file-unreadable");
        assert_eq!(reason(plain("999999").as_bytes()), "framing-file-too-large");
    }

    #[test]
    fn coordinates_of_an_impossible_field_are_not_believed() {
        let data = String::from_utf8(wcs(1.0, 2.0, 0.0, false, &[]))
            .unwrap()
            .replace("0.0016666666666666668", "              0.9    ");
        assert!(read(file(data.as_bytes())).is_err());
    }
}
