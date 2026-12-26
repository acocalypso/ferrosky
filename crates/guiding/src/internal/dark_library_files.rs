// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyGuider/Internal/DarkLibraryFiles.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyGuider/Internal/FitsReader.cs

//! Dark library and defect map files (FITS; PHD2 `darks_defects` read-only fallback). Port of `reference/pins/NINA.Equipment/Equipment/MyGuider/Internal/DarkLibraryFiles.cs` and `FitsReader.cs`.
//!
//! The native library is a multi-HDU FITS file (primary plus IMAGE extensions, one per exposure)
//! under `<guider dir>/darks`. As a fallback PHD2's library
//! (`~/.phd2/darks_defects/PHD2_dark_lib_*.fit`, one HDU per exposure with `EXPOSURE` in
//! seconds) is read, never written, when its frame size matches the guide camera. A native
//! library records the guider's gain and offset setting (-1: the guide camera's own) and is not
//! used with other ones; PHD2's records neither.
//!
//! `ferrosky-imageio` reads and writes one image per file, so the multi-HDU container is
//! handled here, with imageio's card parser. The loaded frames are returned as plain
//! [`GuideFrame`]s; the caller builds the engine's `DarkLibrary` from them.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use ferrosky_guide_engine::core::GuideFrame;
use ferrosky_imageio::fits::header::{CardValue, parse_card};

const BLOCK: usize = 2880;
const CARD: usize = 80;

/// An image HDU: the frame and its header keywords.
type Hdu = (GuideFrame, HashMap<String, String>);

/// A dark library read from disk.
#[derive(Debug, Clone)]
pub struct LoadedDarks {
    /// One master dark per exposure, with `exposure_ms` and `binning` set.
    pub frames: Vec<GuideFrame>,
    /// The file the frames came from.
    pub source: PathBuf,
    /// True when `source` is a PHD2 library.
    pub from_phd2: bool,
}

/// Result of [`DarkLibraryFiles::load`].
#[derive(Debug, Clone)]
pub enum DarkLoad {
    /// A matching library was found.
    Found(LoadedDarks),
    /// The native library was built with another gain or offset; PHD2's is not tried then,
    /// since it would not match either.
    Mismatch(String),
    /// No matching library.
    None,
}

/// Where the dark libraries live.
#[derive(Debug, Clone)]
pub struct DarkLibraryFiles {
    native_dir: PathBuf,
    phd2_dirs: Vec<PathBuf>,
}

impl DarkLibraryFiles {
    /// Libraries under `<guider_dir>/darks`, with PHD2's directories of the user profile as the
    /// read-only fallback.
    #[must_use]
    pub fn new(guider_dir: &Path) -> Self {
        Self::with_phd2_directories(guider_dir, default_phd2_directories())
    }

    /// Like [`Self::new`] with explicit fallback directories (tests pass none).
    #[must_use]
    pub fn with_phd2_directories(guider_dir: &Path, phd2_dirs: Vec<PathBuf>) -> Self {
        Self {
            native_dir: guider_dir.join("darks"),
            phd2_dirs,
        }
    }

    /// The native library directory.
    #[must_use]
    pub fn native_directory(&self) -> &Path {
        &self.native_dir
    }

    /// The PHD2 fallback directories.
    #[must_use]
    pub fn phd2_directories(&self) -> &[PathBuf] {
        &self.phd2_dirs
    }

    /// The native library file of a camera, frame size and binning.
    #[must_use]
    pub fn native_path(&self, camera_name: &str, width: i32, height: i32, binning: i32) -> PathBuf {
        let name = if camera_name.is_empty() {
            "camera"
        } else {
            camera_name
        };
        let safe: String = name
            .chars()
            .map(|c| if c.is_alphanumeric() { c } else { '_' })
            .collect();
        self.native_dir
            .join(format!("darks_{safe}_{width}x{height}_bin{binning}.fits"))
    }

    /// Loads the best available library for the camera.
    #[must_use]
    #[allow(clippy::too_many_arguments, reason = "mirrors the C# signature")]
    pub fn load(
        &self,
        camera_name: &str,
        sensor_width: i32,
        sensor_height: i32,
        binning: i32,
        gain: i32,
        offset: i32,
    ) -> DarkLoad {
        let b = binning.max(1);
        let (w, h) = (sensor_width / b, sensor_height / b);
        let native = self.native_path(camera_name, sensor_width, sensor_height, binning);
        if native.exists() {
            match try_load(&native, w, h, binning, false, Some((gain, offset))) {
                Ok(Some(lib)) => return DarkLoad::Found(lib),
                Ok(None) => {}
                Err(why) => return DarkLoad::Mismatch(why),
            }
        }
        for dir in self.phd2_dirs.iter().filter(|d| d.is_dir()) {
            for file in phd2_files(dir) {
                if let Ok(Some(lib)) = try_load(&file, w, h, binning, true, None) {
                    return DarkLoad::Found(lib);
                }
            }
        }
        DarkLoad::None
    }

    /// Saves master darks as the native library at `path` (see [`Self::native_path`]); the
    /// file replaces the previous one atomically.
    ///
    /// # Errors
    /// The file cannot be written or a frame has fewer pixels than its size.
    pub fn save(
        path: &Path,
        masters: &[GuideFrame],
        gain: Option<i32>,
        offset: Option<i32>,
    ) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let mut part = path.as_os_str().to_owned();
        part.push(".part");
        let part = PathBuf::from(part);
        let result = (|| {
            let mut f = fs::File::create(&part)?;
            for (i, m) in masters.iter().enumerate() {
                let kw = [
                    ("EXPOSURE", fmt_exposure(m.exposure_ms / 1000.0)),
                    ("XBINNING", m.binning.to_string()),
                    ("GAIN", gain.unwrap_or(-1).to_string()),
                    ("OFFSET", offset.unwrap_or(-1).to_string()),
                ];
                write_hdu(&mut f, m.width, m.height, &m.pixels, &kw, i == 0)?;
            }
            // on the disk before it replaces the library, which a power cut would leave empty
            f.sync_all()?;
            drop(f);
            fs::rename(&part, path)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&part);
        }
        result
    }
}

fn default_phd2_directories() -> Vec<PathBuf> {
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from);
    home.map_or_else(Vec::new, |h| {
        vec![
            h.join(".phd2").join("darks_defects"),
            h.join("PHD2").join("darks_defects"),
        ]
    })
}

/// `PHD2_dark_lib_*.fit*` files of `dir`, newest first.
fn phd2_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|e| {
            let n = e.file_name().to_string_lossy().to_lowercase();
            n.starts_with("phd2_dark_lib_") && n.contains(".fit")
        })
        .map(|e| {
            let t = e
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(std::time::UNIX_EPOCH);
            (t, e.path())
        })
        .collect();
    files.sort_by_key(|f| std::cmp::Reverse(f.0));
    files.into_iter().map(|(_, p)| p).collect()
}

/// `Ok(None)`: unreadable or no matching HDU. `Err`: built with other gain or offset.
fn try_load(
    path: &Path,
    width: i32,
    height: i32,
    binning: i32,
    is_phd2: bool,
    camera: Option<(i32, i32)>,
) -> Result<Option<LoadedDarks>, String> {
    let hdus = match fs::read(path)
        .map_err(|e| e.to_string())
        .and_then(|b| read_all(&b))
    {
        Ok(h) => h,
        Err(e) => {
            tracing::warn!(
                "InternalGuider: could not read dark library {}: {e}",
                path.display()
            );
            return Ok(None);
        }
    };
    if let (Some((gain, offset)), Some((_, header))) = (camera, hdus.first())
        && let Some(why) = mismatch(header, gain, offset)
    {
        let name = path
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let msg = format!(
            "the dark library {name} was built with {why}; build it again for these settings"
        );
        tracing::warn!("InternalGuider: {msg}");
        return Err(msg);
    }
    let mut frames = Vec::new();
    for (mut frame, header) in hdus {
        if frame.width != width || frame.height != height {
            continue;
        }
        let Some(seconds) = header
            .get("EXPOSURE")
            .or_else(|| header.get("EXPTIME"))
            .and_then(|e| e.parse::<f64>().ok())
            .filter(|s| *s > 0.0)
        else {
            continue;
        };
        frame.exposure_ms = seconds * 1000.0;
        frame.binning = header
            .get("XBINNING")
            .and_then(|b| b.parse::<i32>().ok())
            .filter(|b| *b > 0)
            .unwrap_or(binning);
        frames.push(frame);
    }
    if frames.is_empty() {
        return Ok(None);
    }
    tracing::info!(
        "InternalGuider: loaded {} darks from {}{}",
        frames.len(),
        if is_phd2 { "PHD2 library " } else { "" },
        path.display()
    );
    Ok(Some(LoadedDarks {
        frames,
        source: path.to_path_buf(),
        from_phd2: is_phd2,
    }))
}

// libraries built before the offset was recorded only have GAIN
fn mismatch(header: &HashMap<String, String>, gain: i32, offset: i32) -> Option<String> {
    let recorded = |k: &str| {
        header
            .get(k)
            .and_then(|v| v.parse::<i32>().ok())
            .map(|i| i.max(-1))
    };
    let describe = |v: i32| {
        if v < 0 {
            "of the guide camera's settings".to_owned()
        } else {
            v.to_string()
        }
    };
    let mut parts = Vec::new();
    if let Some(g) = recorded("GAIN").filter(|g| *g != gain) {
        parts.push(format!("gain {} (now {})", describe(g), describe(gain)));
    }
    if let Some(o) = recorded("OFFSET").filter(|o| *o != offset) {
        parts.push(format!("offset {} (now {})", describe(o), describe(offset)));
    }
    (!parts.is_empty()).then(|| parts.join(" and "))
}

fn fmt_exposure(seconds: f64) -> String {
    let s = format!("{seconds:.3}");
    s.trim_end_matches('0').trim_end_matches('.').to_owned()
}

// ---- FITS multi-HDU container -------------------------------------------------------------

/// Reads every image HDU (primary and IMAGE extensions) with its header keywords. Supports
/// BITPIX 8, 16, 32 and -32 (scaled to 16 bit) and NAXIS 2.
fn read_all(data: &[u8]) -> Result<Vec<Hdu>, String> {
    let mut out = Vec::new();
    let mut offset = 0usize;
    while offset + BLOCK <= data.len() {
        if let Some(hdu) = read_hdu(data, &mut offset)? {
            out.push(hdu);
        }
    }
    Ok(out)
}

fn card_text(v: &CardValue) -> String {
    match v {
        CardValue::Str(s) => s.trim().to_owned(),
        CardValue::Int(i) => i.to_string(),
        CardValue::Float(f) => f.to_string(),
        CardValue::Bool(b) => (if *b { "T" } else { "F" }).to_owned(),
    }
}

fn int(h: &HashMap<String, String>, key: &str) -> Result<i64, String> {
    h.get(key)
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| format!("FITS keyword {key} missing"))
}

fn dbl(h: &HashMap<String, String>, key: &str, default: f64) -> f64 {
    h.get(key).and_then(|v| v.parse().ok()).unwrap_or(default)
}

#[allow(
    clippy::too_many_lines,
    reason = "one pixel decoder per BITPIX, as in the C# reader"
)]
#[allow(clippy::float_cmp)]
fn read_hdu(data: &[u8], offset: &mut usize) -> Result<Option<Hdu>, String> {
    let mut header = HashMap::new();
    let mut end = false;
    while !end {
        if *offset + BLOCK > data.len() {
            return Err("FITS header truncated".to_owned());
        }
        for line in data[*offset..*offset + BLOCK].as_chunks::<CARD>().0 {
            if line.starts_with(b"END     ") {
                end = true;
                break;
            }
            if line.get(8) == Some(&b'=')
                && let Some(card) = parse_card(line)
            {
                header.insert(card.key.clone(), card_text(&card.value));
            }
        }
        *offset += BLOCK;
    }

    let bitpix = int(&header, "BITPIX")?;
    let naxis = int(&header, "NAXIS")?;
    if naxis < 0 {
        return Err("FITS NAXIS is negative".to_owned());
    }
    let mut data_bytes: u64 = 0;
    if naxis > 0 {
        data_bytes = bitpix.unsigned_abs() / 8;
        for a in 1..=naxis {
            let len = int(&header, &format!("NAXIS{a}"))?;
            let len = u64::try_from(len).map_err(|_| format!("FITS axis NAXIS{a} is negative"))?;
            data_bytes = data_bytes.checked_mul(len).ok_or("FITS data too large")?;
        }
    }
    let remaining = (data.len() - *offset) as u64;
    if data_bytes > remaining {
        return Err("FITS data truncated".to_owned());
    }
    let start = *offset;
    let padded = data_bytes.div_ceil(BLOCK as u64) * BLOCK as u64;
    *offset += usize::try_from(padded).map_err(|_| "FITS data too large")?;
    if naxis < 2 {
        return Ok(None);
    }

    let width = i32::try_from(int(&header, "NAXIS1")?).map_err(|_| "bad NAXIS1")?;
    let height = i32::try_from(int(&header, "NAXIS2")?).map_err(|_| "bad NAXIS2")?;
    let bzero = dbl(&header, "BZERO", 0.0);
    let bscale = dbl(&header, "BSCALE", 1.0);
    let n = usize::try_from(width).map_err(|_| "bad NAXIS1")?
        * usize::try_from(height).map_err(|_| "bad NAXIS2")?;
    let bytes = usize::try_from(bitpix.unsigned_abs() / 8).map_err(|_| "bad BITPIX")?;
    if start + n * bytes > data.len() {
        return Err("FITS data truncated".to_owned());
    }
    let src = &data[start..start + n * bytes];
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "clamped to the u16 range"
    )]
    let clamp = |v: f64| v.clamp(0.0, 65535.0) as u16;
    let pixels: Vec<u16> = match bitpix {
        8 => src
            .iter()
            .map(|&b| clamp(f64::from(b) * bscale + bzero))
            .collect(),
        16 => src
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| {
                if bscale == 1.0 && bzero == 32768.0 {
                    u16::from_be_bytes(*c) ^ 0x8000
                } else {
                    clamp(f64::from(i16::from_be_bytes(*c)) * bscale + bzero)
                }
            })
            .collect(),
        32 => src
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| clamp(f64::from(i32::from_be_bytes(*c)) * bscale + bzero))
            .collect(),
        -32 => src
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| {
                let v = f64::from(f32::from_be_bytes(*c)) * bscale + bzero;
                clamp(if v <= 1.0 { v * 65535.0 } else { v })
            })
            .collect(),
        other => return Err(format!("FITS BITPIX={other} not supported")),
    };
    let mut frame = GuideFrame::from_pixels(width, height, pixels).map_err(|e| e.to_string())?;
    frame.bits_per_pixel = if bitpix == 8 { 8 } else { 16 };
    Ok(Some((frame, header)))
}

fn card(key: &str, value: &str) -> [u8; CARD] {
    let text = if value.starts_with('\'') {
        format!("{key:<8}= {value}")
    } else {
        format!("{key:<8}= {value:>20}")
    };
    let mut out = [b' '; CARD];
    let b = text.as_bytes();
    let n = b.len().min(CARD);
    out[..n].copy_from_slice(&b[..n]);
    out
}

/// Writes one 16-bit image HDU (BZERO 32768, so unsigned pixels round-trip exactly).
fn write_hdu(
    w: &mut impl io::Write,
    width: i32,
    height: i32,
    pixels: &[u16],
    keywords: &[(&str, String)],
    primary: bool,
) -> io::Result<()> {
    let n = usize::try_from(width).unwrap_or(0) * usize::try_from(height).unwrap_or(0);
    if pixels.len() < n {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "pixel buffer smaller than the image",
        ));
    }
    let mut header: Vec<u8> = Vec::new();
    let mut push = |c: [u8; CARD]| header.extend_from_slice(&c);
    push(if primary {
        card("SIMPLE", "T")
    } else {
        card("XTENSION", "'IMAGE   '")
    });
    push(card("BITPIX", "16"));
    push(card("NAXIS", "2"));
    push(card("NAXIS1", &width.to_string()));
    push(card("NAXIS2", &height.to_string()));
    push(if primary {
        card("EXTEND", "T")
    } else {
        card("PCOUNT", "0")
    });
    if !primary {
        push(card("GCOUNT", "1"));
    }
    push(card("BZERO", "32768"));
    push(card("BSCALE", "1"));
    for (k, v) in keywords {
        push(card(k, v));
    }
    let mut end = [b' '; CARD];
    end[..3].copy_from_slice(b"END");
    push(end);
    header.resize(header.len().div_ceil(BLOCK) * BLOCK, b' ');
    w.write_all(&header)?;

    let mut buf = vec![0u8; (n * 2).div_ceil(BLOCK) * BLOCK];
    for (dst, &p) in buf.as_chunks_mut::<2>().0.iter_mut().zip(&pixels[..n]) {
        *dst = (p ^ 0x8000).to_be_bytes();
    }
    w.write_all(&buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dark(w: i32, h: i32, ms: f64, fill: u16) -> GuideFrame {
        let mut f =
            GuideFrame::from_pixels(w, h, vec![fill; usize::try_from(w * h).unwrap()]).unwrap();
        f.pixels[1] = 65535;
        f.pixels[2] = 0;
        f.exposure_ms = ms;
        f.binning = 1;
        f
    }

    #[test]
    fn native_library_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let files = DarkLibraryFiles::with_phd2_directories(dir.path(), vec![]);
        let path = files.native_path("Cam [sim:1]", 8, 4, 1);
        DarkLibraryFiles::save(
            &path,
            &[dark(8, 4, 1500.0, 100), dark(8, 4, 3000.0, 200)],
            Some(100),
            None,
        )
        .unwrap();
        let DarkLoad::Found(l) = files.load("Cam [sim:1]", 8, 4, 1, 100, -1) else {
            panic!("not found");
        };
        assert_eq!(l.frames.len(), 2);
        assert!((l.frames[0].exposure_ms - 1500.0).abs() < 1e-9);
        assert_eq!(l.frames[1].pixels[0], 200);
        assert_eq!(l.frames[1].pixels[1], 65535);
        assert_eq!(l.frames[1].pixels[2], 0);
        assert!(!l.from_phd2);
        // another gain: mismatch, and no PHD2 fallback
        assert!(matches!(
            files.load("Cam [sim:1]", 8, 4, 1, 50, -1),
            DarkLoad::Mismatch(_)
        ));
        // other frame size: nothing
        assert!(matches!(
            files.load("Cam [sim:1]", 16, 4, 1, 100, -1),
            DarkLoad::None
        ));
    }

    #[test]
    fn phd2_library_is_a_read_only_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let phd2 = dir.path().join("phd2");
        fs::create_dir_all(&phd2).unwrap();
        // PHD2 writes EXPOSURE only, no GAIN
        let mut f = fs::File::create(phd2.join("PHD2_dark_lib_Sim_.fit")).unwrap();
        for (i, s) in ["2", "4"].iter().enumerate() {
            write_hdu(
                &mut f,
                6,
                6,
                &[7; 36],
                &[("EXPOSURE", (*s).to_owned())],
                i == 0,
            )
            .unwrap();
        }
        drop(f);
        let files =
            DarkLibraryFiles::with_phd2_directories(&dir.path().join("guider"), vec![phd2.clone()]);
        let DarkLoad::Found(l) = files.load("any", 6, 6, 1, 0, 0) else {
            panic!("not found")
        };
        assert!(l.from_phd2);
        assert_eq!(l.frames.len(), 2);
        assert!((l.frames[1].exposure_ms - 4000.0).abs() < 1e-9);
        assert!(!files.native_directory().exists(), "fallback never writes");
    }

    #[test]
    fn truncated_file_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let files = DarkLibraryFiles::with_phd2_directories(dir.path(), vec![]);
        let path = files.native_path("c", 8, 4, 1);
        DarkLibraryFiles::save(&path, &[dark(8, 4, 1000.0, 1)], None, None).unwrap();
        let bytes = fs::read(&path).unwrap();
        fs::write(&path, &bytes[..BLOCK + 10]).unwrap();
        assert!(matches!(files.load("c", 8, 4, 1, -1, -1), DarkLoad::None));
    }
}
