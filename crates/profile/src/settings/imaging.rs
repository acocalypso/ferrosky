// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Imaging (file output) section.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::validate::{Violation, check_range, check_template};

/// Output image file format.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum FileFormat {
    /// FITS.
    #[default]
    Fits,
    /// XISF.
    Xisf,
    /// TIFF.
    Tiff,
}

/// Lossless tile compression for FITS captures.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum FitsCompression {
    /// Write a standard uncompressed FITS image.
    #[default]
    None,
    /// Write tiles compressed with RICE.
    Rice,
    /// Write tiles compressed with GZIP.
    Gzip,
}

/// Options applied when the output format is FITS.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(default, deny_unknown_fields)]
pub struct FitsSettings {
    /// FITS tile compression. Compressed captures have a `.fz` extension.
    pub compression: FitsCompression,
}

/// Lossless XISF compression.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum XisfCompression {
    /// Uncompressed attachment.
    #[default]
    None,
    /// Zlib.
    Zlib,
    /// LZ4.
    Lz4,
    /// LZ4 high compression.
    Lz4Hc,
    /// Zstandard.
    Zstd,
}

/// Optional XISF attachment digest.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "kebab-case")]
pub enum XisfChecksum {
    /// No checksum.
    #[default]
    None,
    /// SHA-1.
    Sha1,
    /// SHA-256.
    Sha256,
    /// SHA-512.
    Sha512,
    /// SHA3-256.
    #[serde(rename = "sha3-256")]
    Sha3_256,
    /// SHA3-512.
    #[serde(rename = "sha3-512")]
    Sha3_512,
}

/// Options for saved XISF attachments.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(default, deny_unknown_fields)]
pub struct XisfSettings {
    /// Lossless codec.
    pub compression: XisfCompression,
    /// Optional checksum.
    pub checksum: XisfChecksum,
    /// Shuffle the two byte planes before compression.
    pub shuffle: bool,
}

/// File name templates per frame type. `{token}` placeholders; `/` creates subfolders.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct NameTemplates {
    /// Light frames.
    pub light: String,
    /// Dark frames.
    pub dark: String,
    /// Flat frames.
    pub flat: String,
    /// Bias frames.
    pub bias: String,
    /// Snapshots.
    pub snapshot: String,
}

impl Default for NameTemplates {
    fn default() -> Self {
        Self {
            light: "{date12}/{type}/{datetime}_{filter}_{sensorTempC}_{exposureS}s_{frame:04}"
                .into(),
            dark: "{date12}/{type}/{datetime}_{exposureS}s_{sensorTempC}_{frame:04}".into(),
            flat: "{date12}/{type}/{datetime}_{filter}_{exposureS}s_{frame:04}".into(),
            bias: "{date12}/{type}/{datetime}_{sensorTempC}_{frame:04}".into(),
            snapshot: "snapshots/{datetime}_{exposureS}s".into(),
        }
    }
}

/// Image saving settings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct ImagingSettings {
    /// Output directory; `null` = the default images directory.
    #[schema(value_type = Option<String>)]
    pub directory: Option<PathBuf>,
    /// File format.
    pub file_format: FileFormat,
    /// FITS output settings.
    pub fits: FitsSettings,
    /// XISF output settings.
    pub xisf: XisfSettings,
    /// Save queue capacity (1 to 16).
    #[schema(minimum = 1, maximum = 16)]
    pub save_queue_length: u8,
    /// File name templates.
    pub name_templates: NameTemplates,
    /// A sequence ends before its next light frame when the disk of the pictures has less free
    /// space than this (GB, 0 = never).
    #[schema(minimum = 0, maximum = 1000)]
    pub stop_below_free_gb: f64,
    /// Wait until the disk has really written each picture. A power cut then costs no finished
    /// picture, but saving takes longer, above all on SD cards.
    pub sync_to_disk: bool,
}

impl Default for ImagingSettings {
    fn default() -> Self {
        Self {
            directory: None,
            file_format: FileFormat::Fits,
            fits: FitsSettings::default(),
            xisf: XisfSettings::default(),
            save_queue_length: 2,
            name_templates: NameTemplates::default(),
            stop_below_free_gb: 1.0,
            sync_to_disk: false,
        }
    }
}

impl ImagingSettings {
    pub(crate) fn validate(&self, p: &str, out: &mut Vec<Violation>) {
        check_range(
            out,
            p,
            "saveQueueLength",
            f64::from(self.save_queue_length),
            1.0,
            16.0,
        );
        check_range(
            out,
            p,
            "stopBelowFreeGb",
            self.stop_below_free_gb,
            0.0,
            1000.0,
        );
        let t = &self.name_templates;
        for (k, v) in [
            ("light", &t.light),
            ("dark", &t.dark),
            ("flat", &t.flat),
            ("bias", &t.bias),
            ("snapshot", &t.snapshot),
        ] {
            check_template(out, &format!("{p}/nameTemplates/{k}"), v);
        }
    }
}
