// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Image file input and output.

use std::fs::File;
use std::io::{self, BufWriter};
use std::path::Path;

pub mod fits;
pub mod tiff;
pub mod xisf;

pub use fits::{
    Card, CardValue, FitsCompression, FitsWriteOptions, fits_header_cards, read_fits,
    read_fits_from, write_compressed_fits, write_fits, write_fits_to,
};
pub use tiff::{read_tiff, read_tiff_from, write_tiff_to};
pub use xisf::{
    XisfChecksum, XisfCompression, XisfWriteOptions, read_xisf, read_xisf_from, write_xisf,
    write_xisf_to,
};

/// Write an unsigned 16-bit TIFF atomically and return its file size.
pub fn write_tiff(
    path: &Path,
    frame: &ferrosky_core::frame::RawFrame,
    sync: bool,
) -> io::Result<u64> {
    use std::io::Write;

    write_atomic(path, sync, |file| {
        let mut writer = BufWriter::new(file);
        let size = write_tiff_to(&mut writer, frame)?;
        writer.flush()?;
        Ok(size)
    })
}

fn write_atomic(
    path: &Path,
    sync: bool,
    encode: impl FnOnce(File) -> io::Result<u64>,
) -> io::Result<u64> {
    let dir = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(dir)?;
    let (file, partial) = tempfile::Builder::new()
        .prefix(".ferrosky-")
        .suffix(".part")
        .tempfile_in(dir)?
        .into_parts();
    let size = encode(file)?;
    if sync {
        File::options().write(true).open(&partial)?.sync_all()?;
    }
    partial.persist(path)?;
    Ok(size)
}
